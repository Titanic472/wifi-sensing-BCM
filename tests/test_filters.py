"""Testy filtrow: maska podnosnych, normalizacja AGC, rejestr."""

import numpy as np
import pytest

from wifi_sensing.filters import (
    FILTERS,
    AgcNormalization,
    SubcarrierMask,
    build_filter,
    normalize,
)
from wifi_sensing.model import CalibrationContext, Frame


def frame(amplitudes, t=0.0):
    a = np.asarray(amplitudes, dtype=float)
    return Frame(t, "test", 0, np.zeros(2 * len(a), dtype=int), a)


def ctx(n=0, min_frames=0):
    return CalibrationContext(collect_from=0.0, end=1.0, duration_s=1.0, n_frames=n,
                              rate=float(n), min_frames=min_frames)


def test_mask_learns_dominant_length_and_active_subcarriers():
    rng = np.random.default_rng(0)
    frames = []
    for i in range(50):
        a = rng.uniform(5, 10, 8)
        a[[0, 7]] = 0                      # zawsze zerowe
        if i < 4:
            a[3] = 0                       # 8% zer -> wciaz aktywna (> 0.9 niezerowych)
        if i < 6:
            a[4] = 0                       # 12% zer -> nieaktywna
        frames.append(frame(a))
    frames += [frame(rng.uniform(1, 2, 3)) for _ in range(10)]  # inna dlugosc
    f = SubcarrierMask()
    section = f.calibrate(frames, ctx(len(frames)))
    assert section["length"] == 8
    assert section["mask"] == [0, 1, 1, 1, 0, 1, 1, 0]
    out = f.apply(frames[10])
    np.testing.assert_array_equal(out.amplitudes, frames[10].amplitudes[f.mask])
    assert f.apply(frames[-1]) is None and f.rejected == 1


def test_mask_errors_keep_old_order_and_messages():
    zeros = [frame(np.zeros(8)) for _ in range(5)]
    with pytest.raises(ValueError, match=r"Za malo pakietow do kalibracji \(5, potrzeba co najmniej 30\)"):
        SubcarrierMask().calibrate(zeros, ctx(5, min_frames=30))
    with pytest.raises(ValueError, match="Za malo aktywnych podnosnych"):
        SubcarrierMask().calibrate(zeros, ctx(5, min_frames=3))
    with pytest.raises(ValueError, match="Brak pakietow"):
        SubcarrierMask().calibrate([], ctx())


def test_mask_round_trip_and_reset():
    f = SubcarrierMask()
    f.load_calibration({"length": 4, "mask": [0, 1, 1, 0]})
    assert f.calibrated and f.calibration_dict() == {"length": 4, "mask": [0, 1, 1, 0]}
    assert f.apply(frame([1, 2, 3, 4])).amplitudes.tolist() == [2.0, 3.0]
    f.reset()
    assert not f.calibrated
    with pytest.raises(ValueError):
        f.load_calibration({"length": 5, "mask": [0, 1, 1, 0]})


def test_agc_normalization():
    f = AgcNormalization()
    out = f.apply(frame([1.0, 2.0, 3.0]))
    np.testing.assert_allclose(out.amplitudes, [0.5, 1.0, 1.5])
    assert f.apply(frame([0.0, 0.0])) is None
    assert normalize(np.array([0.0])) is None
    assert f.calibrate([frame([1.0])], ctx(1)) == {}


def test_filter_keeps_frame_metadata():
    src = Frame(12.5, "serial:X", 777, np.array([3, 4]), np.array([5.0]))
    out = AgcNormalization().apply(src)
    assert (out.time, out.source, out.esp_ms) == (12.5, "serial:X", 777)
    assert out.values is src.values


def test_registry():
    assert set(FILTERS) >= {"subcarrier_mask", "agc_normalization"}
    assert build_filter("subcarrier_mask", {"active_fraction": 0.8}).active_fraction == 0.8
    with pytest.raises(ValueError, match="nieznany filtr"):
        build_filter("nie_ma")
