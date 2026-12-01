"""Polecenie evaluate i eksperymenty (na nagraniach wzorcowych)."""

import csv
import json
from pathlib import Path

import pytest

from recordings import T0, build_entries, write_recording
from wifi_sensing import cli
from wifi_sensing.config import ConfigError
from wifi_sensing.evaluation import experiments, replay_for_evaluation
from wifi_sensing.model import Entry

ROOT = Path(__file__).resolve().parent.parent
DATA = ROOT / "tests" / "data"
GOLDEN = DATA / "enter_exit.tsv"

OLD_FLAGS = ["--window", "2", "--margin", "1.8", "--confirmations", "4", "--percentile", "98",
             "--tolerance", "2.5", "--json", "w.json", "--plot"]


def test_evaluate_json_keys_and_values(tmp_path, capsys):
    out = tmp_path / "wyniki.json"
    code = cli.main(["evaluate", str(GOLDEN), "--json", str(out)])
    assert code == 0
    text = capsys.readouterr().out
    assert "Zgodnosc z przebiegiem na zywo: TAK" in text
    data = json.loads(out.read_text(encoding="utf-8"))
    assert set(data) == {"tolerance_s", "recordings", "total"}
    assert data["total"] is None  # jedno nagranie
    rec = data["recordings"][str(GOLDEN)]
    assert set(rec) == {"description", "params", "params_overridden", "live_consistent",
                        "max_lag_s", "results"}
    assert rec["params_overridden"] is False and rec["live_consistent"] is True
    assert rec["max_lag_s"] < 1.0
    assert "[UWAGA] Opoznienie odbioru" not in text
    expected = json.loads((DATA / "enter_exit.expected.json").read_text(encoding="utf-8"))
    assert rec["results"]["accuracy_3class"] == pytest.approx(
        expected["summary"]["accuracy_3class"])
    assert rec["results"]["entries"] == expected["summary"]["entries"]


def test_evaluate_glob_total_and_plot_dir(tmp_path, capsys):
    out = tmp_path / "w.json"
    code = cli.main(["evaluate", str(DATA / "*.tsv"), "--json", str(out),
                     "--plot-dir", str(tmp_path / "png")])
    assert code == 0
    data = json.loads(out.read_text(encoding="utf-8"))
    assert len(data["recordings"]) == 3 and data["total"]["samples"] > 0
    assert len(list((tmp_path / "png").glob("*_ocena.png"))) == 3


def test_evaluate_overrides_mark_params_as_overridden(tmp_path, capsys):
    out = tmp_path / "w.json"
    cli.main(["evaluate", str(GOLDEN), "--margin", "2.5", "--json", str(out)])
    text = capsys.readouterr().out
    assert "NADPISANE" in text and "Zgodnosc z przebiegiem" not in text
    rec = json.loads(out.read_text(encoding="utf-8"))["recordings"][str(GOLDEN)]
    assert rec["params_overridden"] is True and rec["live_consistent"] is None
    assert rec["params"]["margin"] == 2.5


def test_calib_recording_is_an_external_calibration():
    r = replay_for_evaluation(GOLDEN, calib_recording=DATA / "empty.tsv")
    assert r.overridden and r.live_consistent is None
    assert r.calibration is not None and not r.trace.calibration_errors


def test_evaluate_warns_about_receive_lag(tmp_path, capsys):
    # nagranie, w ktorym komputer czytal 1.5x wolniej niz ESP32 nadawal
    entries = build_entries([(0, "PUSTO")], 30, seed=8, commands=[(0, "label", "PUSTO")])
    slow = [Entry(round(T0 + (e.time - T0) * 1.5, 6), e.kind, e.payload) for e in entries]
    rec = write_recording(tmp_path / "opoznione.tsv", slow)
    out = tmp_path / "w.json"
    assert cli.main(["evaluate", str(rec), "--json", str(out)]) == 0
    assert "[UWAGA] Opoznienie odbioru do" in capsys.readouterr().out
    lag = json.loads(out.read_text(encoding="utf-8"))["recordings"][str(rec)]["max_lag_s"]
    assert 14.0 < lag < 15.0      # 0.5 s opoznienia na kazda sekunde nagrania


def test_evaluate_missing_file_reports_error(capsys):
    assert cli.main(["evaluate", "nie_ma_takiego.tsv"]) == 0
    assert "[BLAD]" in capsys.readouterr().out


def test_evaluate_arguments_parse():
    from wifi_sensing.evaluation.commands import add_evaluate_arguments
    import argparse
    p = argparse.ArgumentParser()
    add_evaluate_arguments(p)
    a = p.parse_args(["a.tsv", "b.tsv", "--calib-recording", "x.tsv", *OLD_FLAGS])
    assert a.recordings == ["a.tsv", "b.tsv"] and a.calib_recording == "x.tsv"
    assert (a.window, a.margin, a.confirmations, a.percentile, a.tolerance) == (
        2.0, 1.8, 4, 98.0, 2.5)
    assert a.json == "w.json" and a.plot is True
    with pytest.raises(SystemExit):  # --calibration i --calib-recording wykluczaja sie
        p.parse_args(["a.tsv", "--calibration", "k.json", "--calib-recording", "x.tsv"])


# ------------------------------------------------------------- experiment

def test_parse_grid_types():
    grid = experiments.parse_grid(["a.b.c=1,2.5,true,abc", "x.y=3"])
    assert grid == [("a.b.c", [1, 2.5, True, "abc"]), ("x.y", [3])]
    assert isinstance(grid[0][1][0], int) and isinstance(grid[0][1][1], float)
    for bad in ("brak_znaku_rownosci", "k=", "=1"):
        with pytest.raises(ValueError):
            experiments.parse_grid([bad])
    with pytest.raises(ValueError):
        experiments.parse_grid(["k=1", "k=2"])


def test_experiment_grid_2x1_outputs(tmp_path, capsys):
    md, csv_path, js = tmp_path / "t.md", tmp_path / "t.csv", tmp_path / "t.json"
    code = cli.main(["experiment", str(GOLDEN),
                     "--grid", "detectors.presence.margin=1.5,3",
                     "--grid", "detectors.presence.window_s=1",
                     "--out-md", str(md), "--out-csv", str(csv_path), "--json", str(js)])
    assert code == 0
    assert "Falszywe alarmy" in capsys.readouterr().out
    lines = md.read_text(encoding="utf-8").strip().splitlines()
    assert len(lines) == 2 + 2 and lines[0].startswith("| detectors.presence.margin |")
    rows = list(csv.DictReader(csv_path.open(encoding="utf-8")))
    assert [r["detectors.presence.margin"] for r in rows] == ["1.5", "3"]
    assert rows[0]["false_alarms"] == "0"
    data = json.loads(js.read_text(encoding="utf-8"))
    assert len(data["rows"]) == 2 and data["rows"][0]["params"]["detectors.presence.window_s"] == 1
    # wiersz z domyslnymi parametrami = wynik evaluate
    base = replay_for_evaluation(GOLDEN)
    from wifi_sensing.evaluation import count_trace, summarize
    assert data["rows"][0]["summary"] == json.loads(
        json.dumps(summarize(count_trace(base.trace, 3.0))))


@pytest.mark.parametrize("key", ["detectors.presence.nie_ma", "detectors.nie_ma.x",
                                 "nie_ma.x", "detectors.presence"])
def test_experiment_unknown_key_fails_clearly(key):
    with pytest.raises(ConfigError):
        experiments.run_experiment([GOLDEN], [(key, [1])])


def test_experiment_cli_unknown_key_returns_error(capsys):
    assert cli.main(["experiment", str(GOLDEN), "--grid", "detectors.presence.zly=1,2"]) == 2
    assert "[BLAD]" in capsys.readouterr().out


def test_experiment_without_grid_is_baseline():
    rows = experiments.run_experiment([GOLDEN], [])
    assert len(rows) == 1 and rows[0]["params"] == {}
