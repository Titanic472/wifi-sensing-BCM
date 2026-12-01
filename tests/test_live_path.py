"""
Test end-to-end: aplikacja na zywo + udawany port, potem odtworzenie nagrania.
Trwa ok. 20 s (czas rzeczywisty), wiec ma znacznik `slow`.
"""

import pytest

import adapters
from live_runner import LiveScenario, run_live
from wifi_sensing.simulator import EMPTY, MOTION, STATIC

pytestmark = pytest.mark.slow


def test_live_run_then_replay_agrees(tmp_path):
    # kalibracja 1 s + 8 s, potem pusto -> ruch -> bez ruchu -> pusto
    scenario = LiveScenario(
        name="live_smoke", seed=5,
        segments=[(0, EMPTY), (10, MOTION), (14, STATIC), (18, EMPTY)],
        duration_s=22, calibration_delay_s=1.0, calibration_s=8.0)
    rec = run_live(scenario, tmp_path / "live.tsv", tmp_path / "work")

    result = adapters.replay(rec)
    assert result["calibration_errors"] == []
    assert len(result["calibrations"]) == 1
    assert result["transitions"] == result["live_transitions"]
    assert result["live_calibrations"][0]["motion_threshold"] == pytest.approx(
        result["calibrations"][0]["motion_threshold"], rel=1e-9)

    states = [new for _, _, new in result["transitions"]]
    assert adapters.STATE_MOTION in states
    assert adapters.STATE_STATIC in states
    assert states[-1] == adapters.STATE_EMPTY
    # Pierwsze wejscie: wykryte kilka sekund po zmianie
    first = result["transitions"][0]
    assert first[1] == EMPTY and first[2] == MOTION
    assert result["summary"]["missed_entries"] == 0
    assert result["n_csi_packets"] > 150
