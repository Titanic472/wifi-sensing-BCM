"""Testy formatu pliku kalibracji oraz komend jako wpisow."""

import json

import pytest

from wifi_sensing import formats
from wifi_sensing.model import LABEL, MARK, LoadCalibration, SetLabel, StartCalibration

CALIBRATION = {
    "format": formats.CALIBRATION_FORMAT, "version": formats.CALIBRATION_VERSION,
    "created": "2026-12-01T12:00:00", "context": {"rate": 10.2},
    "filters": {"subcarrier_mask": {"length": 4, "mask": [0, 1, 1, 0]},
                "agc_normalization": {}},
    "detectors": {"presence": {
        "window": 10, "step": 2, "profile": [1.1, 0.9], "std": [0.1, 0.2],
        "motion_threshold": 0.03, "deviation_threshold": 0.4,
        "packets_per_s": 10.2, "n_frames": 201}},
}


def test_known_format_is_accepted_as_is():
    assert formats.normalize_calibration(CALIBRATION) is CALIBRATION


def test_unknown_format_rejected():
    with pytest.raises(ValueError):
        formats.normalize_calibration({"a": 1})
    with pytest.raises(ValueError):
        formats.normalize_calibration(None)
    # stary plaski format (klucze "dlugosc", "maska", ...) nie jest juz obslugiwany
    with pytest.raises(ValueError):
        formats.normalize_calibration({"dlugosc": 4, "maska": [0, 1, 1, 0]})


def test_other_program_version_rejected_with_hint():
    for version in (2, None, formats.CALIBRATION_VERSION + 1):
        old = dict(CALIBRATION, version=version)
        with pytest.raises(ValueError, match="skalibruj od nowa"):
            formats.normalize_calibration(old)


def test_file_round_trip(tmp_path):
    path = formats.write_calibration(tmp_path / "k" / "kal.json", CALIBRATION)
    assert formats.read_calibration(path) == CALIBRATION
    (tmp_path / "copy.json").write_text(json.dumps(CALIBRATION), encoding="utf-8")
    assert formats.read_calibration(tmp_path / "copy.json") == CALIBRATION


def test_commands_become_entries():
    assert formats.entry_for_command(SetLabel("PUSTO"), 5.0) == (5.0, LABEL, "PUSTO")
    assert formats.entry_for_command(StartCalibration(), 5.0) == (5.0, MARK, "KALIBRACJA_START")
    e = formats.entry_for_command(LoadCalibration({"x": [1.5]}, "k.json"), 5.0)
    assert e.kind == MARK
    assert formats.split_mark(e.payload) == ("KALIBRACJA_WCZYTANA",
                                             {"plik": "k.json", "kalibracja": {"x": [1.5]}})
    with pytest.raises(TypeError):
        formats.entry_for_command(object(), 1.0)
