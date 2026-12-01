"""Testy formatu pliku kalibracji (v1 ze starego kodu i v2) oraz komend jako wpisow."""

import json

import pytest

from wifi_sensing import formats
from wifi_sensing.model import LABEL, MARK, LoadCalibration, SetLabel, StartCalibration

V1 = {
    "dlugosc": 4, "maska": [0, 1, 1, 0], "profil": [1.1, 0.9], "odchylenie": [0.1, 0.2],
    "okno": 10, "krok": 2, "prog_ruchu": 0.03, "prog_odchylenia": 0.4,
    "pakiety_na_s": 10.2, "liczba_pakietow": 201, "utworzono": "2026-12-01T12:00:00",
}


def test_v1_is_converted():
    v2 = formats.normalize_calibration(V1)
    assert v2["format"] == formats.CALIBRATION_FORMAT and v2["version"] == 2
    assert v2["filters"]["subcarrier_mask"] == {"length": 4, "mask": [0, 1, 1, 0]}
    assert v2["detectors"]["presence"] == {
        "window": 10, "step": 2, "profile": [1.1, 0.9], "std": [0.1, 0.2],
        "motion_threshold": 0.03, "deviation_threshold": 0.4,
        "packets_per_s": 10.2, "n_frames": 201}
    assert formats.normalize_calibration(v2) is v2


def test_unknown_format_rejected():
    with pytest.raises(ValueError):
        formats.normalize_calibration({"a": 1})
    with pytest.raises(ValueError):
        formats.normalize_calibration(None)


def test_file_round_trip(tmp_path):
    path = formats.write_calibration(tmp_path / "k" / "kal.json", formats.normalize_calibration(V1))
    assert formats.read_calibration(path) == formats.normalize_calibration(V1)
    (tmp_path / "old.json").write_text(json.dumps(V1), encoding="utf-8")
    assert formats.read_calibration(tmp_path / "old.json") == formats.normalize_calibration(V1)


def test_commands_become_entries():
    assert formats.entry_for_command(SetLabel("PUSTO"), 5.0) == (5.0, LABEL, "PUSTO")
    assert formats.entry_for_command(StartCalibration(), 5.0) == (5.0, MARK, "KALIBRACJA_START")
    e = formats.entry_for_command(LoadCalibration({"x": [1.5]}, "k.json"), 5.0)
    assert e.kind == MARK
    assert formats.split_mark(e.payload) == ("KALIBRACJA_WCZYTANA",
                                             {"plik": "k.json", "kalibracja": {"x": [1.5]}})
    with pytest.raises(TypeError):
        formats.entry_for_command(object(), 1.0)
