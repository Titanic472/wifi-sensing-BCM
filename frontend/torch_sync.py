"""
Latarka telefonu (phone_torch.PhoneTorch) sterowana stanem detektora obecnosci.

- obecnosc (ruch albo bez ruchu) -> latarka ON od razu,
- kazdy inny stan (pusto, kalibracja, brak kalibracji) -> latarka gasnie, gdy
  od ostatniej obecnosci minie `off_delay_s` sekund i nikt sie nie pojawi.

Czas to czas ramki z backendu (obs.time), jak w calym panelu.
"""

from __future__ import annotations

from wifi_sensing.model import PRESENCE_STATES

PRESENCE = frozenset(s.value for s in PRESENCE_STATES)
OFF_DELAY_S = 10.0


class TorchSync:
    """
    Obserwator potoku: `pipeline.add_observer(sync.observe)`.

    Wolany z watku przetwarzania, wiec robi tylko O(1): setter
    `torch.anybody_here` wrzuca stan do kolejek klientow SSE.
    """

    def __init__(self, torch, detector="presence", off_delay_s=OFF_DELAY_S, log=print):
        self.torch = torch
        self.detector = detector
        self.off_delay_s = float(off_delay_s)
        self.log = log
        self._last_seen = None  # czas ostatniej ramki ze stanem obecnosci

    def update(self, state, t):
        """Stan detektora w chwili t -> wlacza albo gasi latarke. Zwraca, czy ma swiecic."""
        if state in PRESENCE:
            self._last_seen = t
            wanted = True
        else:
            wanted = self._last_seen is not None and t - self._last_seen < self.off_delay_s
        if wanted != self.torch.anybody_here:
            self.torch.anybody_here = wanted
            if wanted:
                self.log("[LATARKA] Wlaczona: wykryto obecnosc")
            else:
                self.log(f"[LATARKA] Zgaszona: {self.off_delay_s:g} s bez obecnosci")
        return wanted

    def observe(self, obs):
        info = obs.detectors.get(self.detector, {})
        self.update(info.get("state"), obs.time)
