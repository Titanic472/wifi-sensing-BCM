"""
Konfiguracja: dataclassy, wczytanie TOML i budowa elementow z rejestru.

Kolejnosc (kazda kolejna warstwa nadpisuje poprzednia):
1. wartosci domyslne z dataclass ponizej,
2. configs/default.toml (te same wartosci, opisane dla ludzi),
3. plik podany przez --config (moze zawierac tylko czesc kluczy),
4. opcje z linii polecen.

Przy odtwarzaniu nagrania konfiguracja pochodzi z metadanych nagrania
(klucz "config", a w starych nagraniach "detektor" z polskimi kluczami),
a nie z plikow, zeby wynik nie zalezal od biezacych ustawien.
"""

from __future__ import annotations

import copy
import sys
from dataclasses import dataclass, field, fields
from pathlib import Path
from typing import Any, Dict, List, Optional

if sys.version_info >= (3, 11):
    import tomllib
else:  # pragma: no cover - starszy Python
    import tomli as tomllib

from .detectors import DETECTORS, build_detector
from .filters import FILTERS, build_filter
from .model import State

DEFAULT_CONFIG_PATH = Path(__file__).resolve().parent.parent / "configs" / "default.toml"

# Etykiety, ktore mozna ustawic (prawdziwy stan pokoju)
LABEL_VALUES = (State.EMPTY.value, State.MOTION.value, State.STATIC.value)

DEFAULT_SCENARIO = [[0, State.EMPTY.value], [45, State.MOTION.value],
                    [60, State.STATIC.value], [75, State.MOTION.value],
                    [85, State.EMPTY.value]]


class ConfigError(ValueError):
    pass


@dataclass
class SerialConfig:
    port: Optional[str] = None      # np. COM3, /dev/ttyUSB0, /dev/cu.SLAB_USBtoUART
    baudrate: int = 115200


@dataclass
class CalibrationConfig:
    delay_s: float = 10.0           # czas na wyjscie z pokoju
    duration_s: float = 30.0        # pomiar pustego pokoju
    load: Optional[str] = None      # plik kalibracji zamiast kalibrowania


@dataclass
class FiltersConfig:
    chain: List[str] = field(default_factory=lambda: ["subcarrier_mask", "agc_normalization"])
    params: Dict[str, Dict[str, Any]] = field(default_factory=lambda: {
        "subcarrier_mask": {"active_fraction": 0.9},
    })


@dataclass
class DetectorsConfig:
    enabled: List[str] = field(default_factory=lambda: ["presence"])
    params: Dict[str, Dict[str, Any]] = field(default_factory=lambda: {
        "presence": {"window_s": 1.0, "margin": 1.5, "percentile": 99.0, "confirmations": 3},
        # Parametry detektora naglej zmiany; wlaczany tylko przez enabled
        "fall": {"mode": "relative", "threshold": 3.0, "sigma_k": 5.0, "min_fraction": 0.25,
                 "baseline_frames": 50, "min_frames": 10, "confirm_frames": 2,
                 "cooldown_s": 5.0, "max_freeze_s": 30.0},
    })


@dataclass
class OutputConfig:
    events_dir: str = "zdarzenia"
    calibration_dir: str = "kalibracje"
    recordings_dir: str = "nagrania"


@dataclass
class RecordingConfig:
    enabled: bool = False
    name: str = "nagranie"
    label: str = State.EMPTY.value  # etykieta poczatkowa
    note: Optional[str] = None


@dataclass
class SimulatorConfig:
    seed: int = 1
    packets_per_s: float = 10.0
    extras: bool = True             # RSSI, logi, inne dlugosci, uszkodzone linie
    labels: bool = True             # etykiety ze scenariusza wpisywane automatycznie
    speed: float = 1.0              # 1 = czas rzeczywisty, 0 = najszybciej jak sie da
    scenario: List[List[Any]] = field(default_factory=lambda: copy.deepcopy(DEFAULT_SCENARIO))


@dataclass
class Config:
    serial: SerialConfig = field(default_factory=SerialConfig)
    calibration: CalibrationConfig = field(default_factory=CalibrationConfig)
    filters: FiltersConfig = field(default_factory=FiltersConfig)
    detectors: DetectorsConfig = field(default_factory=DetectorsConfig)
    output: OutputConfig = field(default_factory=OutputConfig)
    recording: RecordingConfig = field(default_factory=RecordingConfig)
    simulator: SimulatorConfig = field(default_factory=SimulatorConfig)

    def to_dict(self):
        """Slownik w ukladzie pliku TOML (do metadanych nagrania i wynikow)."""
        out = {}
        for f in fields(self):
            section = getattr(self, f.name)
            if isinstance(section, FiltersConfig):
                out[f.name] = {"chain": list(section.chain), **copy.deepcopy(section.params)}
            elif isinstance(section, DetectorsConfig):
                out[f.name] = {"enabled": list(section.enabled), **copy.deepcopy(section.params)}
            else:
                out[f.name] = {g.name: copy.deepcopy(getattr(section, g.name))
                               for g in fields(section)}
        return out

    def component_params(self, kind, name):
        section = self.filters if kind == "filters" else self.detectors
        return dict(section.params.get(name, {}))


# ------------------------------------------------------------ scalanie

_LIST_KEYS = {"filters": "chain", "detectors": "enabled"}


def _coerce(value, current, where):
    """Dopasowuje typ wartosci z pliku do typu wartosci domyslnej."""
    if isinstance(current, bool):
        if not isinstance(value, bool):
            raise ConfigError(f"{where}: oczekiwano true/false, jest {value!r}")
        return value
    if isinstance(current, float):
        if isinstance(value, bool) or not isinstance(value, (int, float)):
            raise ConfigError(f"{where}: oczekiwano liczby, jest {value!r}")
        return float(value)
    if isinstance(current, int):
        if isinstance(value, bool) or not isinstance(value, int):
            raise ConfigError(f"{where}: oczekiwano liczby calkowitej, jest {value!r}")
        return value
    if isinstance(current, list):
        if not isinstance(value, list):
            raise ConfigError(f"{where}: oczekiwano listy, jest {value!r}")
        return copy.deepcopy(value)
    # str albo Optional[str]
    if value is None or value == "":
        return None if current is None else value
    if not isinstance(value, (str, Path)):
        raise ConfigError(f"{where}: oczekiwano tekstu, jest {value!r}")
    return str(value)


def merge_dict(cfg, data, strict=True):
    """Naklada slownik w ukladzie TOML na konfiguracje (w miejscu)."""
    if not isinstance(data, dict):
        raise ConfigError("konfiguracja musi byc tabela TOML")
    names = {f.name for f in fields(cfg)}
    for key, value in data.items():
        if key not in names:
            if strict:
                raise ConfigError(f"nieznana sekcja konfiguracji [{key}]")
            continue
        if not isinstance(value, dict):
            raise ConfigError(f"[{key}] musi byc tabela")
        section = getattr(cfg, key)
        if key in _LIST_KEYS:
            _merge_components(section, key, value)
            continue
        section_names = {f.name for f in fields(section)}
        for k, v in value.items():
            if k not in section_names:
                if strict:
                    raise ConfigError(f"nieznany klucz {key}.{k}")
                continue
            setattr(section, k, _coerce(v, getattr(section, k), f"{key}.{k}"))
    return cfg


def _merge_components(section, key, value):
    list_key = _LIST_KEYS[key]
    for k, v in value.items():
        if k == list_key:
            if not isinstance(v, list) or not all(isinstance(x, str) for x in v):
                raise ConfigError(f"{key}.{list_key}: oczekiwano listy nazw")
            setattr(section, list_key, list(v))
        elif isinstance(v, dict):
            section.params.setdefault(k, {}).update(copy.deepcopy(v))
        else:
            raise ConfigError(f"{key}.{k}: oczekiwano tabeli [{key}.{k}] z parametrami")


def set_path(cfg, path, value):
    """Ustawia jedna wartosc, np. set_path(cfg, "detectors.presence.window_s", 2.0)."""
    parts = path.split(".")
    if parts[0] in _LIST_KEYS and len(parts) == 3:
        section = getattr(cfg, parts[0])
        section.params.setdefault(parts[1], {})[parts[2]] = value
        return
    if len(parts) != 2 or not hasattr(cfg, parts[0]):
        raise ConfigError(f"nieznany klucz {path}")
    merge_dict(cfg, {parts[0]: {parts[1]: value}})


def read_toml(path):
    path = Path(path)
    try:
        with open(path, "rb") as f:
            return tomllib.load(f)
    except OSError as e:
        raise ConfigError(f"nie mozna odczytac {path}: {e}") from e
    except tomllib.TOMLDecodeError as e:
        raise ConfigError(f"{path}: blad skladni TOML: {e}") from e


def validate(cfg):
    for name in cfg.filters.chain:
        if name not in FILTERS:
            raise ConfigError(f"nieznany filtr {name!r} (dostepne: {', '.join(sorted(FILTERS))})")
    for name in cfg.detectors.enabled:
        if name not in DETECTORS:
            raise ConfigError(
                f"nieznany detektor {name!r} (dostepne: {', '.join(sorted(DETECTORS))})")
    if cfg.calibration.delay_s < 0 or cfg.calibration.duration_s <= 0:
        raise ConfigError("calibration: delay_s >= 0 i duration_s > 0")
    if cfg.recording.label not in LABEL_VALUES:
        raise ConfigError(f"recording.label musi byc jednym z: {', '.join(LABEL_VALUES)}")
    if cfg.simulator.packets_per_s <= 0 or cfg.simulator.speed < 0:
        raise ConfigError("simulator: packets_per_s > 0 i speed >= 0")
    return cfg


def load_config(path=None, overrides=None, use_default_file=True):
    """
    Args:
        path: plik TOML uzytkownika (opcjonalnie)
        overrides: {"sekcja.klucz": wartosc} z linii polecen; None jest pomijane
        use_default_file: czy wczytac configs/default.toml
    """
    cfg = Config()
    if use_default_file and DEFAULT_CONFIG_PATH.exists():
        merge_dict(cfg, read_toml(DEFAULT_CONFIG_PATH))
    if path:
        merge_dict(cfg, read_toml(path))
    for key, value in (overrides or {}).items():
        if value is not None:
            set_path(cfg, key, value)
    return validate(cfg)


# ---------------------------------------------- stare metadane nagran

# Klucze "detektor" zapisywane przez stary DetektorObecnosci
LEGACY_DETECTOR_KEYS = {
    "czas_kalibracji_s": "calibration.duration_s",
    "opoznienie_kalibracji_s": "calibration.delay_s",
    "okno_s": "detectors.presence.window_s",
    "margines": "detectors.presence.margin",
    "percentyl": "detectors.presence.percentile",
    "potwierdzenia": "detectors.presence.confirmations",
}


def legacy_detector_params(cfg):
    """Parametry w starym ukladzie (klucz "detektor" w metadanych nagrania)."""
    if "presence" not in cfg.detectors.enabled:
        return None
    p = cfg.component_params("detectors", "presence")
    return {
        "czas_kalibracji_s": cfg.calibration.duration_s,
        "opoznienie_kalibracji_s": cfg.calibration.delay_s,
        "okno_s": p.get("window_s"),
        "margines": p.get("margin"),
        "percentyl": p.get("percentile"),
        "potwierdzenia": p.get("confirmations"),
    }


def config_from_metadata(metadata):
    """
    Konfiguracja, z ktora nagranie powstalo. Podstawa sa wartosci domyslne
    z dataclass (nie pliki), zeby odtworzenie bylo powtarzalne.
    """
    cfg = Config()
    if isinstance(metadata.get("config"), dict):
        merge_dict(cfg, metadata["config"], strict=False)
    else:
        legacy = metadata.get("detektor") or {}
        for key, path in LEGACY_DETECTOR_KEYS.items():
            if legacy.get(key) is not None:
                set_path(cfg, path, legacy[key])
    return cfg


# ------------------------------------------------------------ budowa

def build_filters(cfg):
    return [build_filter(name, cfg.component_params("filters", name))
            for name in cfg.filters.chain]


def build_detectors(cfg):
    return [build_detector(name, cfg.component_params("detectors", name))
            for name in cfg.detectors.enabled]
