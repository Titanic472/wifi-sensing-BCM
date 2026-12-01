"""
Generuje nagrania wzorcowe i oczekiwane wyniki.

    .venv/Scripts/python.exe tests/make_golden.py            # wszystkie
    .venv/Scripts/python.exe tests/make_golden.py empty      # wybrane

Nagrania powstaja w czasie rzeczywistym (ok. 1.5 min na nagranie), przez
prawdziwa sciezke na zywo. Oczekiwane wyniki liczy ADAPTER z nagrania.

UWAGA: regenerowac tylko wtedy, gdy zespol swiadomie zmienia zachowanie
detektora (patrz README, "Testy"). Inaczej testy regresji traca sens.
"""

import json
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent))

import adapters  # noqa: E402
from live_runner import LiveScenario, run_live  # noqa: E402
from wifi_sensing.simulator import EMPTY, MOTION, STATIC  # noqa: E402

DATA_DIR = HERE / "data"

SCENARIOS = {
    # kalibracja (22 s), potem ok. 60 s pustego pokoju
    "empty": LiveScenario(
        name="empty", seed=11, segments=[(0, EMPTY)], duration_s=84, extras=False),
    # pusto -> ruch -> bez ruchu -> ruch -> pusto, z szumem na linii
    "enter_exit": LiveScenario(
        name="enter_exit", seed=22,
        segments=[(0, EMPTY), (28, MOTION), (42, STATIC), (58, MOTION),
                  (70, EMPTY)],
        duration_s=86),
    # ponowna kalibracja w polowie nagrania
    "recalibration": LiveScenario(
        name="recalibration", seed=33,
        segments=[(0, EMPTY), (28, MOTION), (38, STATIC), (50, EMPTY),
                  (80, MOTION), (90, EMPTY)],
        duration_s=100, recalibrate_at_s=[52.0]),
}


def build(name):
    scenario = SCENARIOS[name]
    DATA_DIR.mkdir(exist_ok=True)
    rec = DATA_DIR / f"{name}.tsv"
    with tempfile.TemporaryDirectory() as work:
        run_live(scenario, rec, work)
    result = adapters.replay(rec)
    out = DATA_DIR / f"{name}.expected.json"
    out.write_text(json.dumps(result, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"{name}: {result['n_csi_packets']} pakietow, {result['duration_s']:.1f} s, "
          f"{rec.stat().st_size} B, przejscia: {len(result['transitions'])}, "
          f"zgodne z zywo: {result['transitions'] == result['live_transitions']}")


if __name__ == "__main__":
    names = sys.argv[1:] or list(SCENARIOS)
    for n in names:
        build(n)
