"""Testy konfiguracji: domyslne wartosci, pliki TOML, nadpisania, stare metadane."""

import pytest

from wifi_sensing.config import (
    DEFAULT_CONFIG_PATH,
    Config,
    ConfigError,
    build_detectors,
    build_filters,
    config_from_metadata,
    legacy_detector_params,
    load_config,
    merge_dict,
    read_toml,
)


def test_default_toml_matches_dataclass_defaults():
    assert DEFAULT_CONFIG_PATH.exists()
    from_file = Config()
    merge_dict(from_file, read_toml(DEFAULT_CONFIG_PATH))
    assert from_file == Config()
    assert load_config() == Config()


def test_user_file_and_overrides(tmp_path):
    user = tmp_path / "moje.toml"
    user.write_text(
        '[serial]\nport = "COM7"\n'
        "[calibration]\nduration_s = 25\n"
        "[detectors.presence]\nmargin = 2.0\nwindow_s = 2.0\n", encoding="utf-8")
    cfg = load_config(user, {"detectors.presence.window_s": 3.0, "calibration.delay_s": None,
                             "serial.baudrate": 921600})
    assert cfg.serial.port == "COM7" and cfg.serial.baudrate == 921600
    assert cfg.calibration.duration_s == 25.0 and isinstance(cfg.calibration.duration_s, float)
    assert cfg.calibration.delay_s == 10.0               # None nie nadpisuje
    p = cfg.detectors.params["presence"]
    assert p == {"window_s": 3.0, "margin": 2.0, "percentile": 99.0, "confirmations": 3}
    det = build_detectors(cfg)[0]
    assert (det.window_s, det.margin) == (3.0, 2.0)
    assert [f.name for f in build_filters(cfg)] == ["subcarrier_mask", "agc_normalization"]


@pytest.mark.parametrize("text, message", [
    ("[nieznane]\na = 1\n", "nieznana sekcja"),
    ("[serial]\nportt = 'x'\n", "nieznany klucz"),
    ("[calibration]\nduration_s = 'dlugo'\n", "oczekiwano liczby"),
    ("[filters]\nchain = ['nie_ma']\n", "nieznany filtr"),
    ("[detectors]\nenabled = ['nie_ma']\n", "nieznany detektor"),
    ("[recording]\nlabel = 'COS'\n", "recording.label"),
    ("[serial\n", "TOML"),
])
def test_bad_config_is_reported(tmp_path, text, message):
    path = tmp_path / "zly.toml"
    path.write_text(text, encoding="utf-8")
    with pytest.raises(ConfigError, match=message):
        load_config(path)


def test_legacy_metadata_is_honoured():
    meta = {"detektor": {"czas_kalibracji_s": 20.0, "opoznienie_kalibracji_s": 2.0,
                         "okno_s": 1.5, "margines": 2.0, "percentyl": 95.0,
                         "potwierdzenia": 4}}
    cfg = config_from_metadata(meta)
    assert (cfg.calibration.delay_s, cfg.calibration.duration_s) == (2.0, 20.0)
    assert cfg.detectors.params["presence"] == {"window_s": 1.5, "margin": 2.0,
                                                "percentile": 95.0, "confirmations": 4}
    assert legacy_detector_params(cfg) == meta["detektor"]
    assert config_from_metadata({}) == Config()


def test_new_metadata_round_trip():
    cfg = Config()
    cfg.calibration.duration_s = 12.5
    cfg.detectors.params["presence"]["margin"] = 1.75
    cfg.simulator.scenario = [[0, "PUSTO"], [5.5, "OBECNOSC_RUCH"]]
    meta = {"config": cfg.to_dict(), "detektor": {"czas_kalibracji_s": 99.0}}
    assert config_from_metadata(meta) == cfg   # "config" ma pierwszenstwo


def test_to_dict_has_toml_layout():
    d = Config().to_dict()
    assert d["filters"]["chain"] == ["subcarrier_mask", "agc_normalization"]
    assert d["filters"]["subcarrier_mask"] == {"active_fraction": 0.9}
    assert d["detectors"]["enabled"] == ["presence"]
    assert d["detectors"]["presence"]["window_s"] == 1.0
