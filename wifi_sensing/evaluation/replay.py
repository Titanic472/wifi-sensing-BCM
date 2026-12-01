"""
Odtwarzanie nagrania do oceny: konfiguracja z nagrania + opcjonalne
nadpisania parametrow i zewnetrzna kalibracja (z pliku albo z calego innego
nagrania pustego pokoju).
"""

from __future__ import annotations

import copy
import glob
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Optional

from .. import formats
from ..app import build_pipeline
from ..config import Config, ConfigError, config_from_metadata, set_path, validate
from ..detectors import DETECTORS
from ..events import Trace
from ..filters import FILTERS
from ..model import RAW, Frame
from ..sources import RecordingSource


@dataclass
class EvalReplay:
    """Wynik odtworzenia nagrania na potrzeby oceny."""

    path: str
    description: Optional[str]
    config: Any
    overridden: bool            # parametry albo kalibracja inne niz na zywo
    trace: Trace
    start: float                # czas pierwszego wpisu
    calibration: Optional[dict]  # kalibracja po zakonczeniu odtwarzania
    max_lag_s: float = 0.0      # najwieksze opoznienie odbioru (pipeline.ReceiveLag)

    @property
    def live_consistent(self):
        """Czy zmiany stanu z odtworzenia == zapisane na zywo (None, gdy nadpisane)."""
        if self.overridden:
            return None
        return list(self.trace.transitions) == list(self.trace.live_transitions)


def expand_paths(patterns):
    """Rozwija wzorce typu nagrania/*.tsv (PowerShell i cmd tego nie robia)."""
    paths = []
    for pattern in patterns:
        if any(c in str(pattern) for c in "*?["):
            paths += sorted(glob.glob(str(pattern)))
        else:
            paths.append(str(pattern))
    return [Path(p) for p in paths]


def apply_overrides(cfg, overrides):
    """
    Nadpisuje klucze konfiguracji ("detectors.presence.margin": 2.0).
    Nieznany klucz to ConfigError (set_path sam nie sprawdza parametrow
    elementow, a literowka dawalaby po cichu ten sam wynik).
    """
    for path, value in overrides.items():
        if value is None:
            continue
        parts = path.split(".")
        if len(parts) == 3 and parts[0] in ("filters", "detectors"):
            kind, name, key = parts
            registry = FILTERS if kind == "filters" else DETECTORS
            if name not in registry:
                raise ConfigError(f"nieznany element {kind}.{name} w kluczu {path}")
            known = {**_default_params(kind, name), **cfg.component_params(kind, name)}
            if key not in known:
                raise ConfigError(f"nieznany parametr {path} (znane: {', '.join(sorted(known))})")
            # liczba calkowita dla parametru zmiennoprzecinkowego -> float
            if isinstance(known[key], float) and isinstance(value, int) \
                    and not isinstance(value, bool):
                value = float(value)
        set_path(cfg, path, value)
    return validate(cfg)


def _default_params(kind, name):
    return Config().component_params(kind, name)


def frames_from_entries(entries, source_id=""):
    """Wszystkie poprawne pakiety CSI z wpisow nagrania (ucięte linie pomijane)."""
    frames = []
    for e in entries:
        if e.kind != RAW:
            continue
        line = e.payload.strip()
        if not line.startswith("CSI,"):
            continue
        try:
            esp_ms, values, amplitudes = formats.parse_csi_line(line)
        except (ValueError, IndexError):
            continue
        frames.append(Frame(e.time, source_id, esp_ms, values, amplitudes))
    return frames


def calibration_from_recording(path, pipeline):
    """Kalibracja ze WSZYSTKICH pakietow nagrania pustego pokoju."""
    source = RecordingSource(path)
    frames = frames_from_entries(source.entries, source.source_id)
    if len(frames) < 2:
        raise ValueError(f"{path}: za malo pakietow CSI do kalibracji")
    return pipeline.calibrate_on(frames, frames[0].time, frames[-1].time)


def replay_for_evaluation(path, overrides=None, calibration=None, calib_recording=None):
    """
    Przepuszcza nagranie przez potok.

    Args:
        overrides: {"detectors.presence.margin": 2.0, ...} (None = pomijane)
        calibration: plik kalibracji (JSON) zamiast kalibracji z nagrania
        calib_recording: nagranie pustego pokoju, na calosci ktorego kalibrujemy
    """
    if calibration and calib_recording:
        raise ValueError("podaj tylko jedno: calibration albo calib_recording")
    source = RecordingSource(path)
    base = config_from_metadata(source.metadata)
    cfg = apply_overrides(copy.deepcopy(base), overrides or {})
    overridden = cfg.to_dict() != base.to_dict()

    external = calibration is not None or calib_recording is not None
    pipeline = build_pipeline(cfg, follow_calibration_entries=not external)
    trace = Trace().attach(pipeline)
    if calibration:
        pipeline.apply_calibration(formats.read_calibration(calibration))
    elif calib_recording:
        calibration_from_recording(calib_recording, pipeline)
    overridden = overridden or external
    pipeline.run(source)
    return EvalReplay(
        path=str(path), description=source.metadata.get("opis"), config=cfg,
        overridden=overridden, trace=trace,
        start=source.entries[0].time if source.entries else 0.0,
        calibration=pipeline.calibration,
        max_lag_s=pipeline.lag.max_lag_s)
