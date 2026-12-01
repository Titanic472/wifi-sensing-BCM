"""Testy filtrow: maska podnosnych, normalizacja AGC, rejestr."""

import numpy as np
import pytest

from wifi_sensing.filters import (
    FILTERS,
    AgcNormalization,
    SubcarrierMask,
    block_sizes,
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
    # podnosna 1 jest niezerowa, ale dwie pierwsze sa zawsze pomijane (first_word_invalid)
    assert section["mask"] == [0, 0, 1, 1, 0, 1, 1, 0]
    assert f.blocks == ()   # ramka krotsza niz jedno pole LTF = jeden blok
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
    src = Frame(12.5, "serial:X", 777, np.array([3, 4]), np.array([5.0]), (1,))
    out = AgcNormalization().apply(src)
    assert (out.time, out.source, out.esp_ms, out.blocks) == (12.5, "serial:X", 777, (1,))
    assert out.values is src.values


def esp32_frames(n, rng, scale_ht=None):
    """
    Ramki jak z ESP32: 128 amplitud = LLTF (0..63) + HT-LTF (64..127).
    Zerowe: podnosne 0 i 1 bufora (first_word_invalid), DC i ochronne.
    scale_ht(i) - mnoznik skali HT-LTF w pakiecie i (artefakt ESP32).
    """
    profile = rng.uniform(10, 40, 128)
    zero = [0, 1, 32, 64, 96] + list(range(27, 38)) + list(range(64 + 29, 64 + 36))
    profile[zero] = 0
    frames = []
    for i in range(n):
        a = profile * rng.normal(1, 0.01, 128) * rng.uniform(0.8, 1.2)
        if scale_ht is not None:
            a[64:] *= scale_ht(i)
        frames.append(frame(a))
    return frames


def test_mask_splits_esp32_frame_into_ltf_blocks():
    rng = np.random.default_rng(3)
    frames = esp32_frames(40, rng)
    f = SubcarrierMask()
    f.calibrate(frames, ctx(40))
    lltf, ht = int(f.mask[:64].sum()), int(f.mask[64:].sum())
    assert f.blocks == (lltf, ht) and lltf > 0 and ht > 0
    assert f.apply(frames[0]).blocks == (lltf, ht)
    assert "pola LTF" in f.describe()
    g = SubcarrierMask()
    g.load_calibration(f.calibration_dict())
    assert g.blocks == f.blocks
    g.reset()
    assert g.blocks == ()


def test_block_sizes():
    assert block_sizes(np.ones(64, bool)) == ()               # jedno pole
    assert block_sizes(np.ones(100, bool)) == ()              # nie wielokrotnosc 64
    m = np.zeros(192, bool)
    m[2:10] = m[70:75] = m[130:131] = True
    assert block_sizes(m) == (8, 5, 1)
    m[70:75] = False
    assert block_sizes(m) == (8, 1)                           # puste pole pominiete
    m[130:131] = False
    assert block_sizes(m) == ()                               # zostal jeden blok


def test_normalization_per_block_removes_ltf_scale_jumps():
    rng = np.random.default_rng(4)
    # co trzeci pakiet HT-LTF ma o polowe mniejsza skale (jak w nagraniach z ESP32)
    frames = esp32_frames(60, rng, scale_ht=lambda i: 0.5 if i % 3 == 0 else 1.0)
    mask = SubcarrierMask()
    mask.calibrate(frames, ctx(60))
    norm = AgcNormalization()
    out = np.array([norm.apply(mask.apply(f)).amplitudes for f in frames])
    a = mask.blocks[0]
    np.testing.assert_allclose(out[:, :a].mean(axis=1), 1.0)
    np.testing.assert_allclose(out[:, a:].mean(axis=1), 1.0)
    # po normalizacji pakiety z przeskokiem skali nie roznia sie od pozostalych
    assert np.abs(out[::3].mean(axis=0) - out[1::3].mean(axis=0)).max() < 0.05
    # normalizacja calego pakietu naraz (stara) zostawia przeskok w ksztalcie profilu
    whole = np.array([normalize(mask.apply(f).amplitudes) for f in frames])
    assert np.abs(whole[::3].mean(axis=0) - whole[1::3].mean(axis=0)).max() > 0.1


def test_normalize_single_block_is_plain_mean_division():
    a = np.array([1.0, 2.0, 3.0, 6.0])
    np.testing.assert_array_equal(normalize(a), a / a.mean())
    np.testing.assert_array_equal(normalize(a, (4,)), a / a.mean())
    np.testing.assert_array_equal(normalize(a, (1, 2)), a / a.mean())  # zle dlugosci = jeden blok
    np.testing.assert_allclose(normalize(a, (2, 2)), [2 / 3, 4 / 3, 2 / 3, 4 / 3])
    assert normalize(a * [1, 1, 0, 0], (2, 2)) is None                # pusty blok
    assert normalize(np.array([])) is None


def test_registry():
    assert set(FILTERS) >= {"subcarrier_mask", "agc_normalization"}
    assert build_filter("subcarrier_mask", {"active_fraction": 0.8}).active_fraction == 0.8
    with pytest.raises(ValueError, match="nieznany filtr"):
        build_filter("nie_ma")
