"""
Adapter: JEDYNE miejsce w testach, ktore wola obecne API produkcyjne.

Testy i skrypt make_golden.py rozmawiaja tylko z ta warstwa. Po refaktorze
(pakiet `wifi_sensing`, angielskie nazwy) wystarczy przepisac TEN plik tak,
zeby zwracal takie same struktury; oczekiwane wyniki w tests/data/ zostaja.

Kontrakt (nazwy w stylu angielskim, wartosci stanow bez zmian):

    STATE_EMPTY, STATE_MOTION, STATE_STATIC     'PUSTO', 'OBECNOSC_RUCH', 'OBECNOSC_BEZ_RUCHU'
    KIND_RAW, KIND_LABEL, KIND_MARK             typy wpisow nagrania
    parse_csi_line(line) -> (esp_ms, raw_values: list[int], amplitudes: list[float])
                            ValueError dla linii niepelnej/uszkodzonej
    RecordingWriter(path, metadata, label)      .write_raw(line, time) .set_label(label, time)
                                                .mark(name, data, time) .close() .lines_written
    read_recording(path) -> (metadata: dict, entries: list[(time, kind, payload)])
    split_mark(payload) -> (name, data | None)
    now() -> float                              czas jak w nagraniu (zaokraglony do us)
    Lab(work_dir, calibration_delay_s, calibration_s)   aplikacja na zywo z udawanym portem
    replay(path) -> dict                        patrz opis przy funkcji
"""

from __future__ import annotations

import importlib
from types import SimpleNamespace
from unittest import mock

import fake_serial

STATE_EMPTY = "PUSTO"
STATE_MOTION = "OBECNOSC_RUCH"
STATE_STATIC = "OBECNOSC_BEZ_RUCHU"

KIND_RAW = "RAW"
KIND_LABEL = "LABEL"
KIND_MARK = "MARK"


# ------------------------------------------------------------------ formaty

def parse_csi_line(line):
    import dane_csi
    esp_ms, raw, amplitudes = dane_csi.parsuj_linie_csi(line)
    return esp_ms, [int(v) for v in raw], [float(a) for a in amplitudes]


def now():
    import dane_csi
    return dane_csi.czas_teraz()


class RecordingWriter:
    def __init__(self, path, metadata=None, label=None):
        import dane_csi
        self._rec = dane_csi.Nagrywarka(path, metadata, etykieta=label)

    @property
    def lines_written(self):
        return self._rec.liczba_linii

    def write_raw(self, line, time=None):
        self._rec.zapisz_linie(line, time)

    def set_label(self, label, time=None):
        self._rec.ustaw_etykiete(label, time)

    def mark(self, name, data=None, time=None):
        self._rec.znacznik(name, data, time)

    def close(self):
        self._rec.zamknij()


def read_recording(path):
    import dane_csi
    return dane_csi.wczytaj_nagranie(path)


def split_mark(payload):
    import dane_csi
    return dane_csi.rozbij_znacznik(payload)


# --------------------------------------------------------------- aplikacja

class Lab:
    """Aplikacja na zywo (WiFiSensingLab) podlaczona do udawanego portu."""

    def __init__(self, work_dir, calibration_delay_s=2.0, calibration_s=20.0):
        fake_serial.install()
        analiza_danych = importlib.import_module("analiza_danych")
        # Gdyby modul byl zaimportowany wczesniej z prawdziwym pyserial:
        analiza_danych.serial = fake_serial.MODULE
        from wykrywanie_obecnosci import DetektorObecnosci
        detector = DetektorObecnosci(czas_kalibracji_s=calibration_s,
                                     opoznienie_kalibracji_s=calibration_delay_s)
        from pathlib import Path
        work_dir = Path(work_dir)
        self._lab = analiza_danych.WiFiSensingLab(
            "FAKE", 115200,
            events_dir=work_dir / "events",
            calibration_dir=work_dir / "calibrations",
            detector=detector)
        self._thread = None

    def start_recording(self, path, note=None, label=STATE_EMPTY):
        self._lab.start_recording(path, note=note, label=label)

    def set_label(self, label):
        self._lab.set_label(label)

    def start_calibration(self):
        self._lab.start_calibration()

    def start_monitoring(self):
        self._thread = self._lab.start_monitoring()

    def stop_monitoring(self):
        self._lab.stop_monitoring()
        if self._thread is not None:
            self._thread.join(timeout=5)

    @property
    def state(self):
        return self._lab.presence.stan


# ---------------------------------------------------------------- odtwarzanie

def _calibration_dict(k):
    return {
        "motion_threshold": k.prog_ruchu,
        "deviation_threshold": k.prog_odchylenia,
        "window": k.okno,
        "step": k.krok,
        "packets_per_s": k.pakiety_na_s,
        "active_subcarriers": int(k.maska.sum()),
        "n_packets": k.liczba_pakietow,
    }


def _stats(s):
    if s is None:
        return None
    return {"n": s["n"], "median_s": s["mediana_s"], "mean_s": s["srednia_s"], "max_s": s["max_s"]}


def _summary(p):
    return {
        "samples": p["probek_ocenianych"],
        "evaluated_s": p["czas_oceniany_s"],
        "empty_s": p["czas_pusto_s"],
        "accuracy_3class": p["dokladnosc_3_klasy"],
        "accuracy_presence": p["dokladnosc_obecnosc"],
        "sensitivity": p["czulosc_obecnosc"],
        "specificity": p["specyficznosc_obecnosc"],
        "false_alarms": p["falszywe_alarmy"],
        "false_alarms_per_hour": p["falszywe_alarmy_na_godzine"],
        "entries": p["wejscia"],
        "missed_entries": p["pominiete_wejscia"],
        "detection_delay": _stats(p["opoznienie_wykrycia"]),
        "exits": p["wyjscia"],
        "unextinguished_exits": p["niewygaszone_wyjscia"],
        "clearing_delay": _stats(p["opoznienie_wygaszenia"]),
        "delay_to_state": {e: _stats(s) for e, s in p["opoznienie_do_stanu"].items()},
        "unreached_states": dict(p["nieosiagniete_stany"]),
        "confusion": {e: dict(r) for e, r in p["macierz_pomylek"].items()},
    }


def replay(path, tolerance_s=3.0):
    """
    Odtwarza nagranie przez detektor i ocenia je wzgledem etykiet.

    Returns (zwykle struktury, tylko JSON-owe typy):
        transitions        [[t, prev, new], ...] z odtworzenia
        live_transitions   [[t, prev, new], ...] zapisane na zywo (MARK STAN)
        calibrations       [dict, ...] kazda zakonczona kalibracja w odtworzeniu
        live_calibrations  [dict, ...] z MARK KALIBRACJA_KONIEC (zapisane na zywo)
        summary            metryki (angielskie klucze)
        n_csi_packets      ile linii CSI przeszlo przez detektor
        duration_s         czas od pierwszego do ostatniego wpisu
        calibration_errors lista komunikatow
    """
    import ocena_nagrania
    from wykrywanie_obecnosci import DetektorObecnosci

    collected = []

    class RecordingDetector(DetektorObecnosci):
        def _zbieraj_kalibracje(self, amplitudy, teraz):
            wynik = super()._zbieraj_kalibracje(amplitudy, teraz)
            if wynik and wynik["typ"] == "kalibracja_zakonczona":
                collected.append(wynik["kalibracja"])
            return wynik

    args = SimpleNamespace(calibration=None, calib_recording=None, window=None,
                           margin=None, confirmations=None, percentile=None)
    with mock.patch.object(ocena_nagrania, "DetektorObecnosci", RecordingDetector):
        odtw = ocena_nagrania.odtworz(path, args)
    ocena = ocena_nagrania.ocen(odtw, tolerance_s)
    summary = _summary(ocena_nagrania.podsumuj(ocena))

    _, entries = read_recording(path)
    live_cal = []
    for t, kind, payload in entries:
        if kind == KIND_MARK:
            name, data = split_mark(payload)
            if name == "KALIBRACJA_KONIEC" and data:
                live_cal.append({
                    "motion_threshold": data["prog_ruchu"],
                    "deviation_threshold": data["prog_odchylenia"],
                    "window": data["okno"],
                    "packets_per_s": data["pakiety_na_s"],
                })

    return {
        "transitions": [[t, a, b] for t, a, b in odtw["przejscia"]],
        "live_transitions": [[t, a, b] for t, a, b in odtw["przejscia_na_zywo"]],
        "calibrations": [_calibration_dict(k) for k in collected],
        "live_calibrations": live_cal,
        "summary": summary,
        "n_csi_packets": len(odtw["probki"]),
        "duration_s": (entries[-1][0] - entries[0][0]) if entries else 0.0,
        "calibration_errors": list(odtw["bledy_kalibracji"]),
    }
