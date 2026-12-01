"""
Szybkie (bez czasu rzeczywistego) budowanie nagran do testow.

Czas jest wirtualny: t0 + numer_pakietu / tempo (+ staly "jitter" z seeda),
zaokraglony do mikrosekund jak w prawdziwym nagraniu.
"""

from __future__ import annotations

import numpy as np

from wifi_sensing import formats
from wifi_sensing.model import Entry
from wifi_sensing.simulator import EMPTY, SyntheticCSI, SyntheticLineStream

T0 = 1_796_000_000.0
ZERO_LINE = "CSI,0," + ",".join(["0"] * 128)


def build_entries(segments, duration_s, seed=1, packets_per_s=10.0, extras=True,
                  commands=(), zero_frames_at=(), jitter_s=0.003):
    """
    Lista wpisow (Entry) jak z przebiegu na zywo.

    commands: [(czas_s, "label", stan) | (czas_s, "calibrate", None)
               | (czas_s, "load", slownik_kalibracji)]
    zero_frames_at: czasy (s), w ktorych wstawic pakiet z samymi zerami
    """
    gen = SyntheticCSI(segments, seed=seed, packets_per_s=packets_per_s)
    stream = SyntheticLineStream(gen, extras=extras, seed=seed)
    rng = np.random.default_rng(seed + 77)
    pending = sorted(commands, key=lambda c: c[0])
    zeros = sorted(zero_frames_at)
    entries = []
    last = T0
    for tv, line in stream.iter_lines(duration_s):
        t = round(T0 + tv + float(rng.uniform(0, jitter_s)), 6)
        t = max(t, last)
        while pending and pending[0][0] <= tv:
            c_t, kind, arg = pending.pop(0)
            entries.append(_command_entry(round(T0 + c_t, 6), kind, arg))
        while zeros and zeros[0] <= tv:
            zeros.pop(0)
            entries.append(Entry(t, "RAW", ZERO_LINE))
        entries.append(Entry(t, "RAW", line))
        last = t
    return entries


def _command_entry(t, kind, arg):
    from wifi_sensing.model import LoadCalibration, SetLabel, StartCalibration
    if kind == "label":
        cmd = SetLabel(arg)
    elif kind == "calibrate":
        cmd = StartCalibration()
    elif kind == "load":
        cmd = LoadCalibration(arg, "test.json")
    else:
        raise ValueError(kind)
    return formats.entry_for_command(cmd, t)


def write_recording(path, entries, metadata=None):
    w = formats.RecordingWriter(path, metadata or {})
    for e in entries:
        w.write(e)
    w.close()
    return path


def legacy_metadata(delay_s=2.0, duration_s=20.0, window_s=1.0, margin=1.5,
                    percentile=99.0, confirmations=3):
    """Metadane w starym ukladzie (klucz "detektor" z polskimi kluczami)."""
    return {"detektor": {
        "czas_kalibracji_s": duration_s, "opoznienie_kalibracji_s": delay_s,
        "okno_s": window_s, "margines": margin, "percentyl": percentile,
        "potwierdzenia": confirmations,
    }}


DEFAULT_SEGMENTS = [(0, EMPTY), (28, "OBECNOSC_RUCH"), (40, "OBECNOSC_BEZ_RUCHU"),
                    (52, "OBECNOSC_RUCH"), (60, EMPTY)]
