"""Latarka telefonu sterowana detektorem obecnosci: ON od razu, OFF po 10 s bez obecnosci."""

from types import SimpleNamespace

import pytest

from frontend.cli import build_parser
from frontend.torch_sync import TorchSync
from phone_torch import PhoneTorch
from wifi_sensing.app import Monitor
from wifi_sensing.config import load_config
from wifi_sensing.sources import SimulatorSource

EMPTY, MOTION, STATIC = "PUSTO", "OBECNOSC_RUCH", "OBECNOSC_BEZ_RUCHU"


class FakeTorch:
    """Jak PhoneTorch.anybody_here, ale zapisuje kazde ustawienie."""

    def __init__(self):
        self.value = False
        self.changes = []

    @property
    def anybody_here(self):
        return self.value

    @anybody_here.setter
    def anybody_here(self, value):
        self.value = bool(value)
        self.changes.append(self.value)


def make_sync(**kw):
    torch = FakeTorch()
    return torch, TorchSync(torch, log=lambda *_: None, **kw)


@pytest.mark.parametrize("state", [MOTION, STATIC])
def test_presence_turns_torch_on_immediately(state):
    torch, sync = make_sync()
    sync.update(EMPTY, 0.0)
    assert torch.changes == []
    sync.update(state, 1.0)
    assert torch.changes == [True]


def test_torch_goes_off_ten_seconds_after_last_presence():
    torch, sync = make_sync()
    sync.update(MOTION, 100.0)
    sync.update(STATIC, 102.0)        # dalej obecnosc: licznik od 102 s
    sync.update(EMPTY, 103.0)
    sync.update(EMPTY, 111.9)
    assert torch.changes == [True]
    sync.update(EMPTY, 112.0)
    assert torch.changes == [True, False]
    sync.update(EMPTY, 130.0)
    assert torch.changes == [True, False]  # bez powtorzen


def test_presence_during_countdown_restarts_it():
    torch, sync = make_sync()
    sync.update(MOTION, 0.0)
    sync.update(EMPTY, 1.0)
    sync.update(STATIC, 8.0)          # ktos wrocil przed uplywem 10 s
    sync.update(EMPTY, 9.0)
    sync.update(EMPTY, 17.9)
    assert torch.changes == [True]
    sync.update(EMPTY, 18.0)
    assert torch.changes == [True, False]


@pytest.mark.parametrize("state", [None, EMPTY, "BRAK_KALIBRACJI", "KALIBRACJA"])
def test_no_presence_keeps_torch_off(state):
    torch, sync = make_sync()
    for t in range(30):
        sync.update(state, float(t))
    assert torch.changes == []


def test_off_delay_is_configurable():
    torch, sync = make_sync(off_delay_s=2.0)
    sync.update(MOTION, 0.0)
    sync.update(EMPTY, 2.0)
    assert torch.changes == [True, False]


def test_observe_reads_presence_detector_and_frame_time():
    torch, sync = make_sync()
    obs = SimpleNamespace(time=5.0, detectors={"presence": {"state": MOTION}})
    sync.observe(obs)
    assert torch.changes == [True]
    sync.observe(SimpleNamespace(time=15.0, detectors={"presence": {"state": EMPTY}}))
    assert torch.changes == [True, False]
    sync.observe(SimpleNamespace(time=16.0, detectors={}))  # brak detektora = brak obecnosci
    assert torch.changes == [True, False]


def test_real_phone_torch_pushes_state_to_connected_phone():
    torch = PhoneTorch()                # bez serwera: tylko kolejki klientow
    q = torch._subscribe()
    assert q.get_nowait() is False      # stan poczatkowy po podlaczeniu
    sync = TorchSync(torch, log=lambda *_: None)
    sync.update(MOTION, 0.0)
    sync.update(EMPTY, 10.0)
    assert [q.get_nowait(), q.get_nowait()] == [True, False]
    assert q.empty()


def test_simulator_through_monitor_drives_torch(tmp_path):
    cfg = load_config(None, {})
    cfg.output.events_dir = str(tmp_path / "zdarzenia")
    cfg.output.calibration_dir = str(tmp_path / "kalibracje")
    cfg.output.recordings_dir = str(tmp_path / "nagrania")
    cfg.calibration.delay_s = 1.0
    cfg.calibration.duration_s = 10.0
    scenario = [(0, EMPTY), (25, MOTION), (40, EMPTY)]
    source = SimulatorSource(scenario, seed=1, packets_per_s=10.0, extras=False,
                             labels=True, speed=0, duration_s=70)

    monitor = Monitor(cfg, source, log=lambda *_: None, keep_snapshots=True)
    torch = FakeTorch()
    sync = TorchSync(torch, log=lambda *_: None)
    timeline = []                       # (czas, stan detektora, latarka) po kazdej ramce

    def observe(obs):
        sync.observe(obs)
        timeline.append((obs.time, obs.detectors["presence"]["state"], torch.anybody_here))

    monitor.pipeline.add_observer(observe)
    monitor.start_calibration()
    monitor.start()
    monitor.wait(30)
    monitor.stop()

    assert torch.changes == [True, False]
    presence = [t for t, state, _ in timeline if state in (MOTION, STATIC)]
    assert presence, "detektor nie wykryl obecnosci"
    first_on = next(t for t, _, on in timeline if on)
    first_off = next(t for t, _, on in timeline if t > first_on and not on)
    assert first_on == presence[0]
    assert first_off - presence[-1] == pytest.approx(10.0, abs=0.15)  # 10 pakietow/s


def test_parser_torch_options():
    parser = build_parser()
    for command in ("monitor", "simulate"):
        args = parser.parse_args([command])
        assert args.torch_port == 8765 and not args.no_torch
        args = parser.parse_args([command, "--torch-port", "9000", "--no-torch"])
        assert args.torch_port == 9000 and args.no_torch
