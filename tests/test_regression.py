"""
Testy regresji: odtworzenie nagran wzorcowych musi dawac dokladnie te same
decyzje i metryki co w chwili ich wygenerowania (tests/data/*.expected.json).
"""

import json
from pathlib import Path

import pytest

import adapters
from helpers import assert_close

DATA = Path(__file__).parent / "data"
NAMES = ["empty", "enter_exit", "recalibration"]


@pytest.fixture(scope="module", params=NAMES)
def golden(request):
    name = request.param
    expected = json.loads((DATA / f"{name}.expected.json").read_text(encoding="utf-8"))
    return name, expected, adapters.replay(DATA / f"{name}.tsv")


def test_transitions_exact(golden):
    _, expected, actual = golden
    assert actual["transitions"] == expected["transitions"]


def test_live_equals_replay(golden):
    _, expected, actual = golden
    assert actual["live_transitions"] == actual["transitions"]
    assert expected["live_transitions"] == expected["transitions"]


def test_calibrations(golden):
    _, expected, actual = golden
    assert len(actual["calibrations"]) == len(expected["calibrations"]) >= 1
    for a, e in zip(actual["calibrations"], expected["calibrations"]):
        assert a["window"] == e["window"]
        assert a["step"] == e["step"]
        assert a["active_subcarriers"] == e["active_subcarriers"]
        assert a["n_packets"] == e["n_packets"]
        assert a["packets_per_s"] == pytest.approx(e["packets_per_s"], rel=1e-9)
        assert a["motion_threshold"] == pytest.approx(e["motion_threshold"], rel=1e-9)
        assert a["deviation_threshold"] == pytest.approx(e["deviation_threshold"], rel=1e-9)


def test_live_calibrations_match_replay(golden):
    """Progi policzone na zywo (MARK KALIBRACJA_KONIEC) = progi z odtworzenia."""
    _, _, actual = golden
    assert len(actual["live_calibrations"]) == len(actual["calibrations"])
    for live, rep in zip(actual["live_calibrations"], actual["calibrations"]):
        assert live["window"] == rep["window"]
        assert live["motion_threshold"] == pytest.approx(rep["motion_threshold"], rel=1e-9)
        assert live["deviation_threshold"] == pytest.approx(rep["deviation_threshold"], rel=1e-9)
        assert live["packets_per_s"] == pytest.approx(rep["packets_per_s"], rel=1e-9)


def test_summary(golden):
    _, expected, actual = golden
    assert_close(actual["summary"], expected["summary"])


def test_packet_counts(golden):
    _, expected, actual = golden
    assert actual["n_csi_packets"] == expected["n_csi_packets"]
    assert actual["duration_s"] == pytest.approx(expected["duration_s"], rel=1e-9)
    assert actual["calibration_errors"] == expected["calibration_errors"] == []


def test_golden_is_meaningful(golden):
    """Straznik: wzorzec nie moze byc pusty ani trywialny."""
    name, expected, _ = golden
    if name == "empty":
        assert expected["transitions"] == []
        assert expected["summary"]["false_alarms"] == 0
    else:
        assert len(expected["transitions"]) >= 4
        assert expected["summary"]["entries"] >= 1
