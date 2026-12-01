"""Wykres oceny nagrania (matplotlib wczytywany dopiero przy rysowaniu)."""

from __future__ import annotations

from pathlib import Path

import numpy as np

from ..model import State

_LEVEL = {State.EMPTY.value: 0, State.STATIC.value: 1, State.MOTION.value: 2}


def save_plot(replay, counts, path):
    """
    Zapisuje PNG: etykieta kontra decyzja detektora i wyniki detektora na tle
    progu. Zwraca sciezke albo None, gdy nagranie nie ma probek.
    """
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt

    samples = replay.trace.samples
    if not samples:
        return None
    t0 = replay.start
    t = np.array([s[0] - t0 for s in samples])
    truth = [_LEVEL.get(None if s[1] is None else str(s[1]), np.nan) for s in samples]
    decision = [_LEVEL.get(None if s[3] is None else str(s[3]), np.nan) for s in samples]
    motion = [np.nan if s[4] is None else s[4] for s in samples]
    deviation = [np.nan if s[5] is None else s[5] for s in samples]

    fig, (ax1, ax2) = plt.subplots(2, 1, figsize=(14, 7), sharex=True)
    for a, b in replay.trace.calibration_intervals:
        for ax in (ax1, ax2):
            ax.axvspan(a - t0, b - t0, color="tab:blue", alpha=0.1)
    ax1.step(t, truth, where="post", color="k", linewidth=3, alpha=0.4,
             label="Etykieta (prawda)")
    ax1.step(t, decision, where="post", color="tab:red", linewidth=1.5, label="Detektor")
    for tf in counts["false_alarm_times"]:
        ax1.axvline(tf - t0, color="tab:red", linestyle=":", alpha=0.8)
    ax1.set_yticks(list(_LEVEL.values()), list(_LEVEL.keys()))
    ax1.set_ylim(-0.5, 2.5)
    ax1.legend(loc="upper left")
    ax1.set_title(f"{Path(replay.path).name}  (niebieskie tlo = kalibracja, "
                  f"kropkowane = falszywe alarmy)")
    ax1.grid(True, alpha=0.3)

    ax2.plot(t, motion, color="tab:red", label="Ruch")
    ax2.plot(t, deviation, color="tab:orange", label="Odchylenie od pustego pokoju")
    ax2.axhline(1.0, color="k", linestyle="--", alpha=0.7, label="Prog")
    ax2.set_ylabel("Wartosc / prog")
    ax2.set_xlabel("Czas od poczatku nagrania (s)")
    ax2.set_ylim(bottom=0)
    ax2.legend(loc="upper left")
    ax2.grid(True, alpha=0.3)

    fig.tight_layout()
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    fig.savefig(path, dpi=120)
    plt.close(fig)
    return path
