"""Testy linii polecen: parsowanie, nadpisania, simulate bez okna."""

import subprocess
import sys
from pathlib import Path

import pytest

from wifi_sensing import app, cli
from wifi_sensing.app import replay_recording
from wifi_sensing.formats import read_recording

ROOT = Path(__file__).resolve().parent.parent

OLD_FLAGS = ["--port", "COM9", "--baudrate", "921600", "--events-dir", "ev",
             "--calibration-dir", "kal", "--load-calibration", "k.json",
             "--calib-seconds", "25", "--calib-delay", "5", "--window", "2",
             "--margin", "1.8", "--confirmations", "4", "--record", "proba",
             "--recordings-dir", "nag", "--label", "OBECNOSC_RUCH", "--note", "opis"]


def test_monitor_accepts_old_flags_and_maps_them():
    args = cli.build_parser().parse_args(["monitor", *OLD_FLAGS, "--no-gui", "--duration", "3"])
    cfg = cli.config_from_args(args, {**cli.COMMON_OVERRIDES, **cli.SERIAL_OVERRIDES})
    assert (cfg.serial.port, cfg.serial.baudrate) == ("COM9", 921600)
    assert (cfg.output.events_dir, cfg.output.calibration_dir, cfg.output.recordings_dir) == (
        "ev", "kal", "nag")
    assert cfg.calibration.load == "k.json"
    assert (cfg.calibration.duration_s, cfg.calibration.delay_s) == (25.0, 5.0)
    assert cfg.detectors.params["presence"] == {"window_s": 2.0, "margin": 1.8,
                                                "percentile": 99.0, "confirmations": 4}
    assert cfg.recording.enabled and cfg.recording.name == "proba"
    assert (cfg.recording.label, cfg.recording.note) == ("OBECNOSC_RUCH", "opis")
    assert args.no_gui and args.duration == 3.0


def test_defaults_come_from_config():
    args = cli.build_parser().parse_args(["monitor"])
    cfg = cli.config_from_args(args, {**cli.COMMON_OVERRIDES, **cli.SERIAL_OVERRIDES})
    assert cfg.serial.port is None and not cfg.recording.enabled
    args = cli.build_parser().parse_args(["monitor", "--record"])
    assert cli.config_from_args(args, cli.COMMON_OVERRIDES).recording.name == "nagranie"


def test_monitor_without_port_explains(capsys):
    assert cli.main(["monitor", "--no-gui"]) == 2
    assert "--port" in capsys.readouterr().out


def test_help_of_each_command(capsys):
    for argv in (["--help"], ["monitor", "--help"], ["simulate", "--help"]):
        with pytest.raises(SystemExit) as e:
            cli.main(argv)
        assert e.value.code == 0
    out = capsys.readouterr().out
    assert "--scenario" in out and "--calib-seconds" in out


def test_commands_are_registered_from_list():
    calls = []

    def register_extra(subparsers):
        p = subparsers.add_parser("extra")
        p.set_defaults(func=lambda args: calls.append(args.command) or 7)

    cli.COMMANDS.append(register_extra)
    try:
        assert cli.main(["extra"]) == 7 and calls == ["extra"]
    finally:
        cli.COMMANDS.remove(register_extra)


def test_simulate_headless_records_and_replays(tmp_path, capsys):
    argv = ["simulate", "--no-gui", "--speed", "0", "--duration", "75", "--seed", "4",
            "--calib-delay", "2", "--calib-seconds", "20",
            "--scenario", "0:pusto,30:ruch,45:bez_ruchu,58:ruch,66:pusto",
            "--record", "sim test", "--recordings-dir", str(tmp_path / "nagrania"),
            "--events-dir", str(tmp_path / "zdarzenia"),
            "--calibration-dir", str(tmp_path / "kalibracje"), "--note", "symulacja"]
    assert cli.main(argv) == 0
    out = capsys.readouterr().out
    assert "[ALARM" in out and "[KALIBRACJA] Zakonczona" in out

    recordings = list((tmp_path / "nagrania").glob("sim_test_*.tsv"))
    assert len(recordings) == 1
    meta, entries = read_recording(recordings[0])
    assert meta["opis"] == "symulacja" and meta["zrodlo"] == "simulator"
    assert meta["config"]["simulator"]["seed"] == 4
    labels = [e.payload for e in entries if e.kind == "LABEL"]
    assert labels[1:] == ["PUSTO", "OBECNOSC_RUCH", "OBECNOSC_BEZ_RUCHU",
                          "OBECNOSC_RUCH", "PUSTO"]
    assert len(list((tmp_path / "kalibracje").glob("*.json"))) == 1
    assert len(list((tmp_path / "zdarzenia").glob("*.json"))) >= 3

    trace = replay_recording(recordings[0]).trace
    assert trace.transitions == trace.live_transitions
    assert trace.transitions[0][1:] == ("PUSTO", "OBECNOSC_RUCH")



@pytest.mark.parametrize("command", ["monitor", "simulate"])
def test_torch_option(command):
    parse = cli.build_parser().parse_args
    assert parse([command]).torch is None
    assert parse([command, "--torch"]).torch == cli.DEFAULT_TORCH_PORT == 8765
    assert parse([command, "--torch", "9000"]).torch == 9000


class FakeTorch:
    def __init__(self, port):
        self.port = port
        self.values = []
        self.stopped = False

    @property
    def anybody_here(self):
        return self.values[-1] if self.values else False

    @anybody_here.setter
    def anybody_here(self, value):
        self.values.append(value)

    def stop(self):
        self.stopped = True


def test_simulate_drives_torch_from_presence(tmp_path, monkeypatch, capsys):
    torches = []

    def fake_start_torch(port, log=print):
        torches.append(FakeTorch(port))
        return torches[-1]

    monkeypatch.setattr(app, "start_torch", fake_start_torch)
    argv = ["simulate", "--no-gui", "--speed", "0", "--duration", "75", "--seed", "4",
            "--calib-delay", "2", "--calib-seconds", "20", "--no-extras",
            "--scenario", "0:pusto,30:ruch,45:bez_ruchu,58:ruch,66:pusto",
            "--events-dir", str(tmp_path / "zdarzenia"),
            "--calibration-dir", str(tmp_path / "kalibracje"), "--torch"]
    assert cli.main(argv) == 0
    (torch,) = torches
    assert torch.port == 8765 and torch.stopped
    assert True in torch.values and torch.values[-1] is False


def test_torch_port_busy_is_an_error(tmp_path, monkeypatch, capsys):
    def busy(port, log=print):
        raise OSError("Address already in use")

    monkeypatch.setattr(app, "start_torch", busy)
    argv = ["simulate", "--no-gui", "--speed", "0", "--duration", "5",
            "--events-dir", str(tmp_path / "zdarzenia"),
            "--calibration-dir", str(tmp_path / "kalibracje"), "--torch", "9000"]
    assert cli.main(argv) == 1
    assert "serwera latarki na porcie 9000" in capsys.readouterr().out

def test_package_imports_without_matplotlib_and_pyserial():
    code = ("import sys, wifi_sensing.cli, wifi_sensing.app, wifi_sensing.gui, "
            "wifi_sensing.sources; "
            "bad = [m for m in ('matplotlib', 'serial') if m in sys.modules]; "
            "print(bad); sys.exit(1 if bad else 0)")
    result = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True,
                            cwd=ROOT, timeout=60)
    assert result.returncode == 0, result.stdout + result.stderr
