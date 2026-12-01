"""Testy czesci GUI, ktore nie potrzebuja okna."""

from wifi_sensing.gui import calibration_progress, handle_key
from wifi_sensing.model import SetLabel, StartCalibration
from wifi_sensing.pipeline import Snapshot


def snapshot(run):
    return Snapshot(time=0.0, label=None, recording=False, calibrated=False,
                    calibration_run=run, detectors={}, recent_amplitudes=(), n_frames=0,
                    last_rssi=None)


def test_calibration_progress():
    snap = snapshot((100.0, 110.0, 140.0))
    assert calibration_progress(snap, 104.0) == ("czekam", 6.0)
    assert calibration_progress(snap, 120.0) == ("zbieram", 20.0)
    assert calibration_progress(snap, 150.0) == ("zbieram", 0.0)
    assert calibration_progress(snapshot(None), 1.0) is None
    assert calibration_progress(None, 1.0) is None


def test_keys_send_commands():
    sent = []

    class FakePipeline:
        def request_calibration(self):
            sent.append(StartCalibration())

        def set_label(self, label):
            sent.append(SetLabel(label))

    p = FakePipeline()
    assert handle_key(p, "k") and handle_key(p, "1") and handle_key(p, "0")
    assert not handle_key(p, "x")
    assert sent == [StartCalibration(), SetLabel("OBECNOSC_RUCH"), SetLabel("PUSTO")]
