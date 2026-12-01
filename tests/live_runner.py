"""
Uruchamia scenariusz syntetyczny przez PRAWDZIWA sciezke na zywo
(aplikacja + udawany port, czas rzeczywisty) i zapisuje nagranie.
Uzywane przez make_golden.py i test_live_path.py.
"""

import time
from dataclasses import dataclass, field
from pathlib import Path

import adapters
import fake_serial
from wifi_sensing.simulator import EMPTY, SyntheticCSI, SyntheticLineStream


@dataclass
class LiveScenario:
    name: str
    seed: int
    segments: list                 # [(start_s, stan), ...] - prawdziwy stan pokoju
    duration_s: float
    recalibrate_at_s: list = field(default_factory=list)
    calibration_delay_s: float = 2.0
    calibration_s: float = 20.0
    packets_per_s: float = 10.0
    extras: bool = True            # RSSI, logi, inne dlugosci, uszkodzone linie
    label_delay_s: float = 0.3     # "czlowiek" wciska klawisz chwile po zmianie


def run_live(scenario, rec_path, work_dir):
    """Nagrywa scenariusz do rec_path. Trwa scenario.duration_s sekund."""
    gen = SyntheticCSI(scenario.segments, seed=scenario.seed,
                       packets_per_s=scenario.packets_per_s)
    fake_serial.install()
    fake_serial.set_stream_factory(
        lambda: SyntheticLineStream(gen, extras=scenario.extras, seed=scenario.seed),
        packets_per_s=scenario.packets_per_s)

    lab = adapters.Lab(Path(work_dir), scenario.calibration_delay_s, scenario.calibration_s)

    timeline = [(t + scenario.label_delay_s, "label", state)
                for t, state in sorted(scenario.segments) if t > 0]
    timeline += [(t, "calibrate", None) for t in scenario.recalibrate_at_s]
    timeline.sort(key=lambda e: e[0])

    t0 = time.time()
    lab.start_recording(rec_path, note=f"synthetic: {scenario.name}", label=EMPTY)
    lab.start_calibration()
    lab.start_monitoring()
    for t, kind, arg in timeline:
        _sleep_until(t0, t)
        if kind == "label":
            lab.set_label(arg)
        else:
            lab.start_calibration()
    _sleep_until(t0, scenario.duration_s)
    lab.stop_monitoring()
    return Path(rec_path)


def _sleep_until(t0, elapsed_s):
    while True:
        left = t0 + elapsed_s - time.time()
        if left <= 0:
            return
        time.sleep(min(left, 0.05))
