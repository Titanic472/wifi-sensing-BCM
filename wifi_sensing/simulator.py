"""
Syntetyczny generator CSI.

Uzywany przez testy regresji i przez `python -m wifi_sensing simulate`
(demo bez sprzetu). Zalezy tylko od numpy.

Model sygnalu (celowo prosty, ale podobny do prawdziwego LLTF z ESP32):
- 64 podnosne = 128 wartosci int8 (pary im, re); podnosne ochronne i DC
  maja zawsze 0, wiec amplituda tam jest 0,
- pusty pokoj: staly profil amplitud + maly szum,
- ruch: profil modulowany sinusoida (domyslnie 1.3 Hz) z innym przesunieciem
  fazy na kazdej podnosnej,
- obecnosc bez ruchu: inny, staly profil (czlowiek zmienia rozklad odbic),
- AGC: caly pakiet mnozony przez losowe wzmocnienie 0.85-1.15,
- faza kazdej podnosnej jest losowa w kazdym pakiecie (CSI z ESP32 ma
  nieznane przesuniecie fazy, amplituda jest wiarygodna, faza nie).

Czas jest WIRTUALNY: pakiet o numerze n ma czas n / packets_per_s. Dzieki
temu ten sam seed daje te same wartosci niezaleznie od tego, jak szybko
pakiety sa pobierane. Nie wolno zmieniac kolejnosci losowania: nagrania
wzorcowe w tests/data/ powstaly z tego generatora.

Uzycie:
    gen = SyntheticCSI([(0, "PUSTO"), (30, "OBECNOSC_RUCH")], seed=1)
    for t, line in SyntheticLineStream(gen).iter_lines(60):
        ...
"""

from __future__ import annotations

import bisect
from collections import deque

import numpy as np

# Wartosci stanow sa takie same jak w nagraniach (patrz docs/ARCHITEKTURA.md).
EMPTY = "PUSTO"
MOTION = "OBECNOSC_RUCH"
STATIC = "OBECNOSC_BEZ_RUCHU"

# Skroty do podawania scenariusza w linii polecen
STATE_ALIASES = {
    "pusto": EMPTY, "0": EMPTY, EMPTY.lower(): EMPTY,
    "ruch": MOTION, "1": MOTION, MOTION.lower(): MOTION,
    "bez_ruchu": STATIC, "2": STATIC, STATIC.lower(): STATIC,
}


class SyntheticCSI:
    """Generator wartosci CSI dla scenariusza [(start_s, stan), ...]."""

    def __init__(self, scenario, seed=0, packets_per_s=10.0, n_subcarriers=64,
                 noise=0.4, motion_depth=0.15, motion_hz=1.3,
                 static_change=0.15, agc_range=(0.85, 1.15)):
        if not scenario:
            raise ValueError("scenariusz nie moze byc pusty")
        self.scenario = sorted(scenario)
        self._starts = [s for s, _ in self.scenario]
        self.packets_per_s = float(packets_per_s)
        self.n_subcarriers = n_subcarriers
        self.noise = noise
        self.motion_depth = motion_depth
        self.motion_hz = motion_hz
        self.agc_range = agc_range

        rng = np.random.default_rng(seed)
        n = n_subcarriers
        # Podnosne ochronne (poczatek, koniec) i DC (srodek) sa zerowe.
        guard = list(range(0, 6)) + [n // 2] + list(range(n - 5, n))
        self.active = np.ones(n, dtype=bool)
        self.active[guard] = False

        self.empty_profile = 15 + 20 * rng.random(n)
        self.empty_profile[~self.active] = 0
        self.static_profile = self.empty_profile * (1 + static_change * rng.standard_normal(n))
        self.static_profile[~self.active] = 0
        self._subcarrier_phase = np.arange(n)
        # Osobny generator na szum pakietow: kolejnosc wywolan = numer pakietu.
        self._rng = np.random.default_rng(seed + 1)

    def state_at(self, t):
        """Prawdziwy stan pomieszczenia w chwili t (s od poczatku)."""
        i = bisect.bisect_right(self._starts, t) - 1
        return self.scenario[max(i, 0)][1]

    def amplitudes(self, t):
        """Amplitudy (float) dla chwili t. Zuzywa szum z generatora."""
        state = self.state_at(t)
        profile = self.static_profile if state == STATIC else self.empty_profile
        depth = self.motion_depth if state == MOTION else 0.0
        a = profile * (1 + depth * np.sin(
            2 * np.pi * self.motion_hz * t + self._subcarrier_phase))
        a = a + self._rng.normal(0, self.noise, self.n_subcarriers)
        a = np.clip(a, 0, None) * self._rng.uniform(*self.agc_range)
        a[~self.active] = 0
        return a

    def values(self, t):
        """128 wartosci int8 (im, re, im, re, ...) dla chwili t."""
        a = self.amplitudes(t)
        phase = self._rng.uniform(0, 2 * np.pi, self.n_subcarriers)
        vals = np.empty(2 * self.n_subcarriers, dtype=int)
        vals[0::2] = np.clip(np.round(a * np.sin(phase)), -128, 127)
        vals[1::2] = np.clip(np.round(a * np.cos(phase)), -128, 127)
        return vals.tolist()

    def packet_line(self, n):
        """Linia 'CSI,<ms ESP32>,v1,...' dla pakietu numer n (od 0)."""
        t = n / self.packets_per_s
        return format_csi_line(int(round(t * 1000)), self.values(t))


def format_csi_line(esp_ms, values):
    return "CSI,%d," % esp_ms + ",".join(str(v) for v in values)


class SyntheticLineStream:
    """
    Strumien surowych linii tak jak z portu szeregowego odbiornika.

    Oprocz pakietow CSI (numer n -> czas n / packets_per_s) wstawia, gdy
    extras=True, deterministycznie (zaleznie od numeru pakietu):
    - ucieta pierwsza linie (jak przy podlaczeniu w polowie linii),
    - linie RSSI co 25 pakietow i log STAT co 100,
    - pakiet o innej dlugosci (384 wartosci) co 97 pakietow,
    - kilka uszkodzonych linii CSI.
    Dodatkowe linie uzywaja osobnego generatora, wiec nie zmieniaja
    samego sygnalu.
    """

    CORRUPTED = {
        37: "CSI,3700,4,-5,1",         # urwana w pol pary (nieparzysta liczba wartosci)
        211: "CSI,21100,abc,2,3,4",    # nie-liczba
        400: "CSI,40000",              # za krotka
        733: "CSI,73300,1,2,3,x9,5,6",  # smiec w srodku
    }

    def __init__(self, generator, extras=True, seed=0):
        self.gen = generator
        self.extras = extras
        self._n = 0
        self._queue = deque()
        self._rng = np.random.default_rng(seed + 1000)
        if extras:
            self._queue.append("12,-4,7,3")  # ucieta pierwsza linia

    def next_line(self):
        """Nastepna linia (str, bez znaku konca linii)."""
        if self._queue:
            return self._queue.popleft()
        n = self._n
        self._n += 1
        main = self.gen.packet_line(n)
        if self.extras:
            k = n + 1
            ms = int(round(n / self.gen.packets_per_s * 1000))
            if k % 25 == 0:
                self._queue.append("RSSI,%d,%d" % (ms, -45 + int(self._rng.integers(-3, 4))))
            if k % 100 == 0:
                self._queue.append("[CSI_RECEIVER] STAT: CSI razem=%d, od nadajnika=%d" % (k, k))
            if k % 97 == 0:
                long_vals = self._rng.integers(-40, 41, size=384).tolist()
                self._queue.append(format_csi_line(ms, long_vals))
            if k in self.CORRUPTED:
                self._queue.append(self.CORRUPTED[k])
        return main

    def next_timed_line(self):
        """(czas_wirtualny_s, linia) - ten sam czas co w iter_lines()."""
        t = self._n / self.gen.packets_per_s
        return t, self.next_line()

    def iter_lines(self, duration_s):
        """Generuje (czas_wirtualny_s, linia) bez opoznien - do szybkich testow."""
        total = int(duration_s * self.gen.packets_per_s)
        while self._n < total or self._queue:
            t = self._n / self.gen.packets_per_s
            yield t, self.next_line()


def parse_scenario(text):
    """
    "0:pusto,45:ruch,60:bez_ruchu" -> [(0.0, "PUSTO"), (45.0, "OBECNOSC_RUCH"), ...].
    Stan mozna podac pelna nazwa, skrotem (pusto/ruch/bez_ruchu) albo cyfra 0/1/2.
    """
    scenario = []
    for part in text.split(","):
        part = part.strip()
        if not part:
            continue
        start, sep, state = part.partition(":")
        if not sep:
            raise ValueError(f"zly fragment scenariusza {part!r} (oczekiwano CZAS:STAN)")
        key = state.strip().lower()
        if key not in STATE_ALIASES:
            raise ValueError(f"nieznany stan {state!r} w scenariuszu")
        scenario.append((float(start), STATE_ALIASES[key]))
    if not scenario:
        raise ValueError("scenariusz nie moze byc pusty")
    return sorted(scenario)
