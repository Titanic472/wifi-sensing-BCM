"""
Wykresy na zywo (matplotlib).

GUI tylko czyta migawki potoku (pipeline.snapshot) i wysyla komendy przez
kolejke. matplotlib jest importowany dopiero w run_gui(), wiec modul da sie
zaimportowac bez ekranu.

Klawisze w oknie wykresow:
    k       - ponowna kalibracja
    0, 1, 2 - etykieta prawdziwego stanu (PUSTO, RUCH, BEZ_RUCHU)
"""

from __future__ import annotations

import numpy as np

from .model import LABEL_KEYS, State

STATE_COLORS = {
    State.EMPTY.value: "tab:green",
    State.STATIC.value: "tab:orange",
    State.MOTION.value: "tab:red",
}


def calibration_progress(snapshot, now):
    """
    (faza, pozostale_sekundy) albo None, gdy nie trwa kalibracja.
    faza: "czekam" (czas na wyjscie z pokoju) lub "zbieram".
    """
    if snapshot is None or snapshot.calibration_run is None:
        return None
    _, collect_from, ends_at = snapshot.calibration_run
    if now < collect_from:
        return "czekam", collect_from - now
    return "zbieram", max(0.0, ends_at - now)


def handle_key(pipeline, key):
    """Reakcja na klawisz (osobno, zeby dalo sie przetestowac bez okna)."""
    if key == "k":
        pipeline.request_calibration()
        return True
    if key in LABEL_KEYS:
        pipeline.set_label(LABEL_KEYS[key])
        return True
    return False


def run_gui(pipeline, detector="presence"):
    """Otwiera okno i odswieza je co 100 ms; wraca po zamknieciu okna."""
    import matplotlib.pyplot as plt
    from matplotlib.animation import FuncAnimation

    # Domyslnie 'k' w matplotlib przelacza skale logarytmiczna osi X -
    # zabieramy ten klawisz na potrzeby kalibracji.
    plt.rcParams["keymap.xscale"] = [
        key for key in plt.rcParams["keymap.xscale"] if key != "k"
    ]

    fig, (ax1, ax2) = plt.subplots(2, 1, figsize=(12, 8))
    fig.suptitle("Wi-Fi Sensing - wykrywanie obecnosci   "
                 "[k = kalibracja | 0/1/2 = etykieta: pusto/ruch/bez ruchu]",
                 fontsize=12)
    state = {"colorbar": None}

    fig.canvas.mpl_connect("key_press_event", lambda event: handle_key(pipeline, event.key))

    def update_plots(_):
        snap = pipeline.snapshot
        if snap is None:
            return
        info = snap.detectors.get(detector, {})
        rec_info = f"   |   REC, etykieta: {snap.label}" if snap.recording else ""

        # --- Gorny wykres: cechy obecnosci w jednostkach progu
        ax1.clear()
        progress = calibration_progress(snap, pipeline.clock())
        if progress is not None:
            phase, remaining = progress
            if phase == "czekam":
                title = f"KALIBRACJA: opusc pomieszczenie (start za {remaining:.0f} s)"
            else:
                title = f"KALIBRACJA: pomiar pustego pokoju (zostalo {remaining:.0f} s)"
            ax1.set_title(title + rec_info, color="tab:blue", fontweight="bold")
        elif not snap.calibrated:
            ax1.set_title("Brak kalibracji - nacisnij 'k'" + rec_info, color="gray")
        else:
            history = info.get("history", ())
            if history:
                t_end = history[-1][0]
                t = [h[0] - t_end for h in history]
                ax1.plot(t, [h[1] for h in history], color="tab:red",
                         linewidth=2, label="Ruch")
                ax1.plot(t, [h[2] for h in history], color="tab:orange",
                         linewidth=2, label="Odchylenie od pustego pokoju")
            ax1.axhline(y=1.0, color="k", linestyle="--", alpha=0.7, label="Prog")
            ax1.set_ylim(bottom=0)
            ax1.set_xlabel("Czas (s, 0 = teraz)")
            ax1.set_ylabel("Wartosc / prog")
            ax1.legend(loc="upper left")
            current = info.get("state", "")
            ax1.set_title(f"Stan: {current}" + rec_info,
                          color=STATE_COLORS.get(current, "black"), fontweight="bold")
        ax1.grid(True, alpha=0.3)

        # --- Dolny wykres: spektrogram amplitud
        if snap.n_frames <= 10 or not snap.recent_amplitudes:
            return
        recent = snap.recent_amplitudes
        # Tylko pakiety o dlugosci ostatniego, zeby imshow sie nie wysypal
        length = len(recent[-1])
        matrix = [a for a in recent if len(a) == length and length > 0]
        ax2.clear()
        if matrix:
            image = ax2.imshow(np.array(matrix).T, aspect="auto", cmap="viridis",
                               interpolation="nearest")
            if state["colorbar"] is None:
                state["colorbar"] = fig.colorbar(image, ax=ax2)
                state["colorbar"].set_label("Amplituda")
            else:
                state["colorbar"].update_normal(image)
            ax2.set_ylabel("Podnosna")
            ax2.set_xlabel("Czas (probki)")
            ax2.set_title("Spektrogram CSI (amplituda na podnosna)")

        fig.tight_layout()

    animation = FuncAnimation(fig, update_plots, interval=100, cache_frame_data=False)
    plt.show()
    return animation
