"""
Ocena skutecznosci na nagraniach i eksperymenty na parametrach.

    replay_for_evaluation(sciezka, overrides, calibration, calib_recording) -> EvalReplay
    count_trace(trace, tolerance_s) -> surowe liczniki; merge_counts; summarize
    run_experiment(nagrania, grid) -> wiersze tabeli
"""

from .experiments import parse_grid, run_experiment  # noqa: F401
from .metrics import count_trace, evaluate_trace, merge_counts, summarize  # noqa: F401
from .replay import EvalReplay, expand_paths, replay_for_evaluation  # noqa: F401
