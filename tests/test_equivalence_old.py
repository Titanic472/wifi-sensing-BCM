"""
Rownowaznosc z kodem sprzed refaktoru (ocena_nagrania.odtworz +
wykrywanie_obecnosci). Nagrania sa budowane w locie, a porownanie jest
DOKLADNE (==, bez tolerancji): kazda probka, kazda zmiana stanu, kazda
kalibracja. Przypadki obejmuja to, czego nie ma w nagraniach wzorcowych:
pakiety z samymi zerami, granica "za malo pakietow", bledy kalibracji,
wczytana kalibracja w starym formacie, inne parametry.

Gdy stary kod zostanie usuniety (pozniejsza faza), test sie pominie.
"""

from types import SimpleNamespace
from unittest import mock

import numpy as np
import pytest

from recordings import (
    DEFAULT_SEGMENTS,
    T0,
    ZERO_LINE,
    build_entries,
    legacy_metadata,
    write_recording,
)
from wifi_sensing import formats
from wifi_sensing.app import replay_recording
from wifi_sensing.model import Entry, StartCalibration

ocena_nagrania = pytest.importorskip("ocena_nagrania")
wykrywanie_obecnosci = pytest.importorskip("wykrywanie_obecnosci")


def old_replay(path):
    collected = []

    class RecordingDetector(wykrywanie_obecnosci.DetektorObecnosci):
        def _zbieraj_kalibracje(self, amplitudy, teraz):
            wynik = super()._zbieraj_kalibracje(amplitudy, teraz)
            if wynik and wynik["typ"] == "kalibracja_zakonczona":
                collected.append(wynik["kalibracja"])
            return wynik

    args = SimpleNamespace(calibration=None, calib_recording=None, window=None,
                           margin=None, confirmations=None, percentile=None)
    with mock.patch.object(ocena_nagrania, "DetektorObecnosci", RecordingDetector):
        odtw = ocena_nagrania.odtworz(path, args)
    return odtw, collected


def assert_same(path):
    odtw, old_cals = old_replay(path)
    trace = replay_recording(path).trace

    assert trace.samples == odtw["probki"]
    assert trace.transitions == odtw["przejscia"]
    assert trace.label_changes == odtw["zmiany_etykiet"]
    assert trace.calibration_intervals == odtw["wykluczone"]
    assert trace.calibration_errors == odtw["bledy_kalibracji"]
    assert trace.live_transitions == odtw["przejscia_na_zywo"]

    assert len(trace.calibrations) == len(old_cals)
    for new, old in zip(trace.calibrations, old_cals):
        mask = new["filters"]["subcarrier_mask"]
        p = new["detectors"]["presence"]
        assert mask["length"] == old.dlugosc
        assert mask["mask"] == old.maska.astype(int).tolist()
        assert p["profile"] == old.profil.tolist()
        assert p["std"] == old.odchylenie.tolist()
        assert p["window"] == old.okno and p["step"] == old.krok
        assert p["motion_threshold"] == old.prog_ruchu
        assert p["deviation_threshold"] == old.prog_odchylenia
        assert p["packets_per_s"] == old.pakiety_na_s
        assert p["n_frames"] == old.liczba_pakietow
    return odtw, old_cals, trace


def _labels(segments, delay=0.3):
    return [(t + delay, "label", s) for t, s in segments]


def test_standard_scenario_with_extras(tmp_path):
    entries = build_entries(DEFAULT_SEGMENTS, 70, seed=4,
                            commands=[(0, "calibrate", None)] + _labels(DEFAULT_SEGMENTS))
    odtw, cals, _ = assert_same(write_recording(tmp_path / "a.tsv", entries, legacy_metadata()))
    assert len(cals) == 1 and len(odtw["przejscia"]) >= 3


def test_frames_before_calibration_and_recalibration(tmp_path):
    segs = [(0, "PUSTO"), (30, "OBECNOSC_RUCH"), (38, "PUSTO"), (70, "OBECNOSC_BEZ_RUCHU")]
    entries = build_entries(segs, 85, seed=9, commands=[
        (3, "calibrate", None), (40, "calibrate", None), (55.5, "calibrate", None)]
        + _labels(segs))
    _, cals, trace = assert_same(write_recording(tmp_path / "b.tsv", entries, legacy_metadata()))
    assert len(cals) == 2  # druga kalibracja przerwana przez trzecia
    assert trace.samples[0][3] == "BRAK_KALIBRACJI"


def test_zero_frames_during_calibration_and_detection(tmp_path):
    entries = build_entries(DEFAULT_SEGMENTS, 65, seed=5, extras=True,
                            commands=[(0, "calibrate", None)] + _labels(DEFAULT_SEGMENTS),
                            zero_frames_at=[3.05, 7.5, 12.2, 30.0, 41.3, 41.4])
    assert_same(write_recording(tmp_path / "c.tsv", entries, legacy_metadata()))


def test_minimum_frames_counted_before_normalisation(tmp_path):
    """len(A) >= 3*okno, ale po odrzuceniu zerowych pakietow len(N) < 3*okno: kalibracja przechodzi."""
    entries = build_entries([(0, "PUSTO"), (10, "OBECNOSC_RUCH")], 20, seed=6, extras=False,
                            commands=[(0, "calibrate", None)],
                            zero_frames_at=[0.55, 1.55, 2.55])
    meta = legacy_metadata(delay_s=0.0, duration_s=3.0)
    odtw, cals, _ = assert_same(write_recording(tmp_path / "d.tsv", entries, meta))
    assert odtw["bledy_kalibracji"] == []
    k = cals[0]
    assert k.liczba_pakietow < 3 * k.okno  # przypadek brzegowy naprawde wystapil


def test_too_few_frames_error_then_success(tmp_path):
    entries = build_entries(DEFAULT_SEGMENTS, 70, seed=7, commands=[
        (0, "calibrate", None), (5, "calibrate", None)] + _labels(DEFAULT_SEGMENTS))
    path = write_recording(tmp_path / "e.tsv", entries, legacy_metadata(delay_s=0.0, duration_s=2.0))
    odtw, _, _ = assert_same(path)
    assert odtw["bledy_kalibracji"] and odtw["bledy_kalibracji"][0].startswith("Za malo pakietow")


def _zero_entries(t_start, n, rate=10.0):
    return [Entry(round(T0 + t_start + i / rate, 6), "RAW", ZERO_LINE) for i in range(n)]


def test_error_order_few_frames_and_no_active_subcarriers(tmp_path):
    entries = [formats.entry_for_command(StartCalibration(), T0)]
    entries += _zero_entries(0.0, 15)
    path = write_recording(tmp_path / "f.tsv", entries, legacy_metadata(delay_s=0.0, duration_s=1.4))
    odtw, _, _ = assert_same(path)
    assert odtw["bledy_kalibracji"][0].startswith("Za malo pakietow")


def test_error_no_active_subcarriers(tmp_path):
    entries = [formats.entry_for_command(StartCalibration(), T0)]
    entries += _zero_entries(0.0, 60)
    path = write_recording(tmp_path / "g.tsv", entries, legacy_metadata(delay_s=0.0, duration_s=5.0))
    odtw, _, _ = assert_same(path)
    assert odtw["bledy_kalibracji"] == ["Za malo aktywnych podnosnych w danych"]


def test_loaded_v1_calibration(tmp_path):
    # Kalibracja policzona starym kodem na osobnym nagraniu pustego pokoju
    cal_entries = build_entries([(0, "PUSTO")], 25, seed=12, commands=[(0, "calibrate", None)])
    cal_path = write_recording(tmp_path / "cal.tsv", cal_entries, legacy_metadata())
    _, cals = old_replay(cal_path)
    v1 = cals[0].do_slownika()

    entries = build_entries(DEFAULT_SEGMENTS, 70, seed=13, commands=[
        (0, "calibrate", None), (35, "load", v1), (36, "label", "OBECNOSC_RUCH")]
        + _labels(DEFAULT_SEGMENTS))
    _, _, trace = assert_same(write_recording(tmp_path / "h.tsv", entries, legacy_metadata()))
    assert len(trace.transitions) >= 2


@pytest.mark.parametrize("params", [
    dict(window_s=2.0, margin=2.0, percentile=95.0, confirmations=2),
    dict(window_s=0.3, margin=1.2, percentile=90, confirmations=1),
])
def test_other_parameters(tmp_path, params):
    entries = build_entries(DEFAULT_SEGMENTS, 70, seed=21, packets_per_s=20.0, commands=[
        (0, "calibrate", None)] + _labels(DEFAULT_SEGMENTS))
    meta = legacy_metadata(delay_s=1.0, duration_s=15.0, **params)
    assert_same(write_recording(tmp_path / "i.tsv", entries, meta))


def test_golden_recordings_sample_by_sample():
    from pathlib import Path
    for name in ("empty", "enter_exit", "recalibration"):
        odtw, cals, trace = assert_same(Path(__file__).parent / "data" / f"{name}.tsv")
        assert np.isfinite([s[4] for s in trace.samples]).all()
