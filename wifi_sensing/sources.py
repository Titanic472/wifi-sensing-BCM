"""
Zrodla wpisow dla potoku: port szeregowy, nagranie, symulator.

Zrodlo to iterowalny obiekt zwracajacy Entry (albo None, gdy chwilowo nie
ma danych, zeby potok mogl wykonac komendy), z metodami:
    clock()  biezacy czas zrodla (s od 1970) - nim potok stempluje komendy
    close()  konczy iteracje (mozna wolac z innego watku)
i atrybutem `source_id`.

pyserial jest importowany dopiero w SerialSource, wiec reszta pakietu dziala
bez niego.
"""

from __future__ import annotations

import time
from pathlib import Path

from .formats import now, read_recording
from .model import LABEL, RAW, Entry
from .simulator import SyntheticCSI, SyntheticLineStream


class SourceError(Exception):
    """Nie da sie otworzyc zrodla (komunikat jest gotowy do wypisania)."""


def list_serial_ports():
    """[(urzadzenie, opis), ...] albo [] gdy brak pyserial."""
    try:
        from serial.tools import list_ports
    except ImportError:
        return []
    return [(p.device, p.description) for p in list_ports.comports()]


class SerialSource:
    """Linie z odbiornika ESP32 przez port szeregowy."""

    def __init__(self, port, baudrate=921600, timeout=1.0, log=print, silence_warning_s=5.0):
        try:
            import serial
        except ImportError as e:
            raise SourceError("Brak biblioteki pyserial (pip install pyserial)") from e
        self._serial = serial
        self.port = port
        self.baudrate = baudrate
        self.source_id = f"serial:{port}"
        self.log = log
        self.silence_warning_s = silence_warning_s
        self._closed = False
        try:
            self._conn = serial.Serial(port, baudrate, timeout=timeout)
        except serial.SerialException as e:
            raise SourceError(
                f"[BLAD] Nie udalo sie polaczyc z {port}: {e}\n"
                "Sprawdz:\n"
                "1. Czy port jest poprawny (Windows: COM3, Linux: /dev/ttyUSB0, "
                "macOS: /dev/cu.SLAB_USBtoUART); liste pokazuje "
                "python -m serial.tools.list_ports -v\n"
                "2. Czy sa zainstalowane sterowniki USB-UART (CP210x)\n"
                "3. Czy port nie jest zajety przez inny program (np. monitor portu)"
            ) from e
        log(f"[OK] Polaczono z {port}, predkosc {baudrate}")

    def __iter__(self):
        last_data = time.monotonic()
        first_line = True
        while not self._closed:
            try:
                raw = self._conn.readline()
            except Exception as e:  # noqa: BLE001 - pyserial zglasza rozne wyjatki przy zamknieciu
                if not self._closed:
                    self.log(f"[BLAD] Utracono polaczenie z portem: {e}")
                return
            if not raw:
                # Timeout - ostrzegamy, jesli od dawna nic nie przychodzi
                if time.monotonic() - last_data > self.silence_warning_s:
                    self.log(f"[UWAGA] Brak danych z portu od ponad "
                             f"{self.silence_warning_s:.0f} sekund")
                    last_data = time.monotonic()
                yield None
                continue

            t = now()
            line = raw.decode("utf-8", errors="replace").rstrip("\r\n")
            if not line.strip():
                continue
            last_data = time.monotonic()
            if first_line:
                first_line = False
                self.log(f"[OK] Odebrano pierwsza linie z ESP32: {line.strip()[:60]}")
            yield Entry(t, RAW, line)

    def clock(self):
        return now()

    def close(self):
        self._closed = True
        try:
            if self._conn.is_open:
                self._conn.close()
        except Exception:  # noqa: BLE001
            pass


class RecordingSource:
    """Wpisy z pliku nagrania, bez opoznien (czas pochodzi z pliku)."""

    def __init__(self, path):
        self.path = Path(path)
        self.metadata, self.entries = read_recording(self.path)
        self.source_id = f"recording:{self.path.name}"
        self._last = self.entries[0].time if self.entries else 0.0
        self._closed = False

    def __iter__(self):
        for entry in self.entries:
            if self._closed:
                return
            self._last = entry.time
            yield entry

    def clock(self):
        """Czas ostatniego wpisu (komendy przy odtwarzaniu sa deterministyczne)."""
        return self._last

    def close(self):
        self._closed = True


class SimulatorSource:
    """
    Linie z generatora syntetycznego (wifi_sensing.simulator) - demo bez sprzetu.

    Czas wpisu = start + czas wirtualny pakietu, wiec ten sam seed daje te
    same dane. speed=1 to czas rzeczywisty, speed=5 piec razy szybciej,
    speed=0 bez czekania (wtedy clock() = czas ostatniego wpisu, czyli
    caly przebieg jest deterministyczny). labels=True wstawia etykiety
    ze scenariusza (prawdziwy stan pokoju), wiec nagranie od razu nadaje sie
    do oceny.
    """

    def __init__(self, scenario, seed=0, packets_per_s=10.0, extras=True, labels=True,
                 speed=1.0, duration_s=None, start_time=None):
        self.scenario = sorted((float(s), str(state)) for s, state in scenario)
        self.generator = SyntheticCSI(self.scenario, seed=seed, packets_per_s=packets_per_s)
        self.stream = SyntheticLineStream(self.generator, extras=extras, seed=seed)
        self.labels = labels
        self.speed = float(speed or 0.0)
        self.duration_s = duration_s
        self.source_id = "simulator"
        self._start_time = start_time
        self._t0 = None
        self._m0 = None
        self._last = None
        self._closed = False

    def _ensure_started(self):
        if self._t0 is None:
            self._t0 = now() if self._start_time is None else float(self._start_time)
            self._m0 = time.monotonic()

    def __iter__(self):
        self._ensure_started()
        rate = self.generator.packets_per_s
        total = None if self.duration_s is None else int(self.duration_s * rate)
        pending = list(self.scenario) if self.labels else []
        stream = self.stream
        while not self._closed:
            if total is not None and not (stream._n < total or stream._queue):
                return
            tv = stream._n / rate
            if self.speed > 0 and not self._sleep_until(tv):
                return
            while pending and pending[0][0] <= tv:
                start, state = pending.pop(0)
                yield Entry(round(self._t0 + start, 6), LABEL, state)
            _, line = stream.next_timed_line()
            self._last = round(self._t0 + tv, 6)
            yield Entry(self._last, RAW, line)

    def _sleep_until(self, tv):
        """Czeka do chwili wirtualnej tv; False, gdy zrodlo zamknieto."""
        target = self._m0 + tv / self.speed
        while not self._closed:
            left = target - time.monotonic()
            if left <= 0:
                return True
            time.sleep(min(left, 0.1))
        return False

    def clock(self):
        self._ensure_started()
        if self.speed > 0:
            return round(self._t0 + (time.monotonic() - self._m0) * self.speed, 6)
        return self._t0 if self._last is None else self._last

    def close(self):
        self._closed = True
