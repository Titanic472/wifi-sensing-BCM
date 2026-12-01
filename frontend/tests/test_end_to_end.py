"""Symulator -> Monitor (backend bez zmian) -> most panelu: dochodza ramki i zmiany stanu."""

from frontend.bridge import Bridge
from wifi_sensing.app import Monitor
from wifi_sensing.config import load_config
from wifi_sensing.sources import SimulatorSource


def test_simulator_through_monitor_reaches_bridge(tmp_path):
    cfg = load_config(None, {})
    cfg.output.events_dir = str(tmp_path / "zdarzenia")
    cfg.output.calibration_dir = str(tmp_path / "kalibracje")
    cfg.output.recordings_dir = str(tmp_path / "nagrania")
    cfg.calibration.delay_s = 1.0
    cfg.calibration.duration_s = 10.0
    scenario = [(0, "PUSTO"), (25, "OBECNOSC_RUCH"), (40, "PUSTO")]
    source = SimulatorSource(scenario, seed=1, packets_per_s=10.0, extras=False,
                             labels=True, speed=0, duration_s=60)

    monitor = Monitor(cfg, source, log=lambda *_: None, keep_snapshots=True)
    bridge = Bridge(monitor.pipeline, is_running=lambda: monitor.running,
                    source_id=source.source_id)
    monitor.pipeline.add_observer(bridge.observe)
    monitor.pipeline.bus.subscribe(bridge.on_event)
    monitor.start_calibration()
    monitor.start()
    monitor.wait(30)
    monitor.stop()

    update = bridge.next_update()
    frames = update["frames"]
    assert len(frames) == 600
    assert [f[0] for f in frames] == list(range(1, 601))

    texts = [(e["level"], e["text"]) for e in update["events"]]
    assert any(level == "ok" and text.startswith("Kalibracja zakończona") for level, text in texts)
    assert any(level == "alarm" for level, _ in texts)  # PUSTO -> RUCH
    assert any(level == "state" and text.startswith("Ruch → Pusto") for level, text in texts)

    status = update["status"]
    assert status["calibrated"] and status["state"] == "PUSTO" and not status["running"]
    assert status["source"] == "simulator" and status["pps"] == 10.0
