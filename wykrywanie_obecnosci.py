"""
Wykrywanie obecnosci czlowieka w pomieszczeniu na podstawie amplitud CSI.

Idea:
1. Kalibracja na pustym pomieszczeniu. Przez kilkadziesiat sekund zbieramy
   amplitudy i zapamietujemy "odcisk" pustego pokoju: srednia i odchylenie
   amplitudy na kazdej podnosnej. Sprawdzamy tez, jakie wartosci przyjmuja
   nasze cechy, gdy nikogo nie ma, i z tego wyznaczamy progi.
2. W czasie rzeczywistym liczymy dwie cechy na przesuwajacym sie oknie
   (domyslnie ok. 1 s pakietow):
   - ruch: jak bardzo amplitudy zmieniaja sie w czasie wewnatrz okna.
     Poruszajacy sie czlowiek powoduje szybkie zmiany odbic.
   - odchylenie od pustego pokoju: jak bardzo sredni profil amplitud w oknie
     rozni sie od profilu z kalibracji. Czlowiek stojacy bez ruchu nie
     powoduje szybkich zmian, ale zmienia rozklad odbic, wiec profil jest
     trwale inny niz w pustym pokoju.
3. Decyzja: ruch powyzej progu -> OBECNOSC_RUCH, w przeciwnym razie
   odchylenie powyzej progu -> OBECNOSC_BEZ_RUCHU, w przeciwnym razie PUSTO.
   Zmiana stanu wymaga kilku potwierdzen z rzedu (histereza).

Modul nie zalezy od portu szeregowego, wiec mozna go uzyc takze na danych
nagranych wczesniej (np. do liczenia skutecznosci - patrz ocena_nagrania.py).
Wszystkie metody przyjmuja opcjonalny `czas` (sekundy od 1970); bez niego
uzywany jest biezacy czas komputera. Przy odtwarzaniu nagrania podajemy czas
z nagrania, dzieki czemu decyzje sa takie same jak na zywo.
"""

import json
import threading
import time
from collections import Counter, deque
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path

import numpy as np

STAN_BRAK_KALIBRACJI = "BRAK_KALIBRACJI"
STAN_KALIBRACJA = "KALIBRACJA"
STAN_PUSTO = "PUSTO"
STAN_RUCH = "OBECNOSC_RUCH"
STAN_BEZ_RUCHU = "OBECNOSC_BEZ_RUCHU"

STANY_OBECNOSCI = (STAN_RUCH, STAN_BEZ_RUCHU)

# Minimalne odchylenie na podnosnej (w jednostkach znormalizowanych, gdzie
# srednia amplituda pakietu = 1). Chroni przed dzieleniem przez ~0.
MIN_ODCHYLENIE = 1e-3


def normalizuj(amplitudy):
    """
    Dzieli amplitudy pakietu przez ich srednia.

    ESP32 ma automatyczna regulacje wzmocnienia (AGC), ktora potrafi
    przeskalowac caly pakiet naraz. Po normalizacji porownujemy ksztalt
    profilu amplitud, a nie jego bezwzgledna skale.
    """
    srednia = float(np.mean(amplitudy))
    if srednia <= 0:
        return None
    return amplitudy / srednia


def policz_cechy(okno, profil, odchylenie):
    """
    Liczy cechy dla jednego okna.

    Args:
        okno: macierz (pakiety x podnosne) znormalizowanych amplitud
        profil: srednia amplituda na podnosnej w pustym pokoju
        odchylenie: odchylenie standardowe na podnosnej w pustym pokoju

    Returns:
        (ruch, odchylenie_profilu)
    """
    ruch = float(np.mean(np.std(okno, axis=0)))
    odchylenie_profilu = float(
        np.mean(np.abs(okno.mean(axis=0) - profil) / odchylenie)
    )
    return ruch, odchylenie_profilu


@dataclass
class Kalibracja:
    """Wynik kalibracji na pustym pomieszczeniu."""

    dlugosc: int            # dlugosc wektora amplitud (inne pakiety odrzucamy)
    maska: np.ndarray       # bool: ktore podnosne sa aktywne
    profil: np.ndarray      # srednia znormalizowana amplituda (aktywne podnosne)
    odchylenie: np.ndarray  # odchylenie standardowe (aktywne podnosne)
    okno: int               # liczba pakietow w oknie analizy
    krok: int               # co ile pakietow liczymy cechy
    prog_ruchu: float
    prog_odchylenia: float
    pakiety_na_s: float
    liczba_pakietow: int
    utworzono: str

    def zapisz(self, sciezka):
        sciezka = Path(sciezka)
        sciezka.parent.mkdir(parents=True, exist_ok=True)
        with open(sciezka, "w", encoding="utf-8") as f:
            json.dump(self.do_slownika(), f, indent=2)
        return sciezka

    @classmethod
    def wczytaj(cls, sciezka):
        with open(Path(sciezka), encoding="utf-8") as f:
            return cls.z_slownika(json.load(f))

    def do_slownika(self):
        return {
            "dlugosc": self.dlugosc,
            "maska": self.maska.astype(int).tolist(),
            "profil": self.profil.tolist(),
            "odchylenie": self.odchylenie.tolist(),
            "okno": self.okno,
            "krok": self.krok,
            "prog_ruchu": self.prog_ruchu,
            "prog_odchylenia": self.prog_odchylenia,
            "pakiety_na_s": self.pakiety_na_s,
            "liczba_pakietow": self.liczba_pakietow,
            "utworzono": self.utworzono,
        }

    @classmethod
    def z_slownika(cls, d):
        return cls(
            dlugosc=int(d["dlugosc"]),
            maska=np.array(d["maska"], dtype=bool),
            profil=np.array(d["profil"], dtype=float),
            odchylenie=np.array(d["odchylenie"], dtype=float),
            okno=int(d["okno"]),
            krok=int(d["krok"]),
            prog_ruchu=float(d["prog_ruchu"]),
            prog_odchylenia=float(d["prog_odchylenia"]),
            pakiety_na_s=float(d["pakiety_na_s"]),
            liczba_pakietow=int(d["liczba_pakietow"]),
            utworzono=d["utworzono"],
        )


class DetektorObecnosci:
    """
    Detektor obecnosci: kalibracja + klasyfikacja w czasie rzeczywistym.

    Metody sa bezpieczne watkowo: pakiety dodaje watek czytajacy port,
    a ponowna kalibracje moze uruchomic watek okna wykresow.
    """

    def __init__(self, czas_kalibracji_s=30.0, opoznienie_kalibracji_s=10.0,
                 okno_s=1.0, margines=1.5, percentyl=99.0, potwierdzenia=3):
        """
        Args:
            czas_kalibracji_s: ile sekund zbierac dane pustego pokoju
            opoznienie_kalibracji_s: ile sekund czekac przed kalibracja
                (czas na wyjscie z pomieszczenia)
            okno_s: dlugosc okna analizy w sekundach
            margines: mnoznik progu ponad wartosci z pustego pokoju
            percentyl: ktory percentyl cech z kalibracji przyjac za "szum"
            potwierdzenia: ile ocen z rzedu musi wskazac nowy stan
        """
        self.czas_kalibracji_s = czas_kalibracji_s
        self.opoznienie_kalibracji_s = opoznienie_kalibracji_s
        self.okno_s = okno_s
        self.margines = margines
        self.percentyl = percentyl
        self.potwierdzenia = potwierdzenia

        self._lock = threading.Lock()
        self.kalibracja = None
        self.stan = STAN_BRAK_KALIBRACJI
        self.wynik_ruchu = 0.0       # ruch / prog_ruchu
        self.wynik_odchylenia = 0.0  # odchylenie / prog_odchylenia
        # (czas, wynik_ruchu, wynik_odchylenia, stan) - do wykresow
        self.historia = deque(maxlen=400)
        self.odrzucone_pakiety = 0
        self._probki = []
        self._start_kalibracji = 0.0
        self._reset_okna()

    def _reset_okna(self):
        self._okno = deque()
        self._od_oceny = 0
        self._kandydat = None
        self._licznik_kandydata = 0

    def parametry(self):
        """Parametry detektora (zapisywane w naglowku nagrania)."""
        return {
            "czas_kalibracji_s": self.czas_kalibracji_s,
            "opoznienie_kalibracji_s": self.opoznienie_kalibracji_s,
            "okno_s": self.okno_s,
            "margines": self.margines,
            "percentyl": self.percentyl,
            "potwierdzenia": self.potwierdzenia,
        }

    # ------------------------------------------------------------ kalibracja

    def rozpocznij_kalibracje(self, czas=None):
        """Zaczyna (lub zaczyna od nowa) kalibracje na pustym pokoju."""
        teraz = time.time() if czas is None else czas
        with self._lock:
            self.kalibracja = None
            self.stan = STAN_KALIBRACJA
            self._probki = []
            self._start_kalibracji = teraz + self.opoznienie_kalibracji_s
            self.historia.clear()
            self.odrzucone_pakiety = 0
            self._reset_okna()

    def ustaw_kalibracje(self, kalibracja):
        """Uzywa gotowej kalibracji (np. wczytanej z pliku)."""
        with self._lock:
            self.kalibracja = kalibracja
            self.stan = STAN_PUSTO
            self.historia.clear()
            self._reset_okna()

    def postep_kalibracji(self, czas=None):
        """
        Zwraca (faza, pozostale_sekundy) albo None, gdy nie trwa kalibracja.
        faza: "czekam" (czas na wyjscie z pokoju) lub "zbieram".
        """
        if self.stan != STAN_KALIBRACJA:
            return None
        teraz = time.time() if czas is None else czas
        if teraz < self._start_kalibracji:
            return "czekam", self._start_kalibracji - teraz
        koniec = self._start_kalibracji + self.czas_kalibracji_s
        return "zbieram", max(0.0, koniec - teraz)

    def _zbieraj_kalibracje(self, amplitudy, teraz):
        if teraz < self._start_kalibracji:
            return None  # jeszcze czas na wyjscie z pokoju

        self._probki.append(np.asarray(amplitudy, dtype=float))
        czas = teraz - self._start_kalibracji
        if czas < self.czas_kalibracji_s:
            return None

        try:
            self.kalibracja = self.policz_kalibracje(self._probki, czas)
        except ValueError as e:
            self.stan = STAN_BRAK_KALIBRACJI
            self._probki = []
            return {"typ": "blad_kalibracji", "opis": str(e)}

        self._probki = []
        self.stan = STAN_PUSTO
        self._reset_okna()
        return {"typ": "kalibracja_zakonczona", "kalibracja": self.kalibracja}

    def policz_kalibracje(self, probki, czas_s):
        """
        Liczy kalibracje z listy wektorow amplitud zebranych w pustym pokoju
        w ciagu `czas_s` sekund. Nie zmienia stanu detektora.
        """
        if not probki:
            raise ValueError("Brak pakietow w czasie kalibracji")

        # ESP32 moze dawac pakiety o roznej dlugosci (zaleznie od typu ramki).
        # Bierzemy najczestsza dlugosc, reszte pomijamy.
        dlugosc, _ = Counter(len(p) for p in probki).most_common(1)[0]
        A = np.array([p for p in probki if len(p) == dlugosc])

        pakiety_na_s = len(probki) / czas_s
        okno = max(5, int(round(pakiety_na_s * self.okno_s)))
        krok = max(1, okno // 4)
        if len(A) < 3 * okno:
            raise ValueError(
                f"Za malo pakietow do kalibracji ({len(A)}, potrzeba "
                f"co najmniej {3 * okno}). Wydluz kalibracje lub zwieksz "
                f"tempo nadawania."
            )

        # Aktywne podnosne: niezerowe w zdecydowanej wiekszosci pakietow
        # (podnosne ochronne i DC sa zawsze zerowe).
        maska = (A > 0).mean(axis=0) > 0.9
        if maska.sum() < 4:
            raise ValueError("Za malo aktywnych podnosnych w danych")

        znormalizowane = [normalizuj(w) for w in A[:, maska]]
        N = np.array([w for w in znormalizowane if w is not None])

        profil = N.mean(axis=0)
        odchylenie = np.maximum(N.std(axis=0), MIN_ODCHYLENIE)

        # Rozklad cech w pustym pokoju -> progi
        ruchy, odchylenia = [], []
        for i in range(0, len(N) - okno + 1, krok):
            r, o = policz_cechy(N[i:i + okno], profil, odchylenie)
            ruchy.append(r)
            odchylenia.append(o)

        prog_ruchu = float(np.percentile(ruchy, self.percentyl)) * self.margines
        prog_odchylenia = float(np.percentile(odchylenia, self.percentyl)) * self.margines

        return Kalibracja(
            dlugosc=dlugosc,
            maska=maska,
            profil=profil,
            odchylenie=odchylenie,
            okno=okno,
            krok=krok,
            prog_ruchu=max(prog_ruchu, 1e-6),
            prog_odchylenia=max(prog_odchylenia, 1e-6),
            pakiety_na_s=pakiety_na_s,
            liczba_pakietow=len(N),
            utworzono=datetime.now().isoformat(),
        )

    # ------------------------------------------------------------- detekcja

    def dodaj_pakiet(self, amplitudy, czas=None):
        """
        Przekazuje amplitudy jednego pakietu CSI.

        Args:
            amplitudy: wektor amplitud (po jednej na podnosna)
            czas: czas odebrania pakietu (s od 1970); domyslnie teraz

        Returns:
            None albo slownik opisujacy zdarzenie:
            - {"typ": "kalibracja_zakonczona", "kalibracja": Kalibracja}
            - {"typ": "blad_kalibracji", "opis": str}
            - {"typ": "zmiana_stanu", "poprzedni": str, "stan": str,
               "wynik_ruchu": float, "wynik_odchylenia": float}
        """
        teraz = time.time() if czas is None else czas
        with self._lock:
            if self.stan == STAN_KALIBRACJA:
                return self._zbieraj_kalibracje(amplitudy, teraz)
            if self.kalibracja is None:
                return None
            return self._wykrywaj(amplitudy, teraz)

    def _wykrywaj(self, amplitudy, teraz):
        k = self.kalibracja
        if len(amplitudy) != k.dlugosc:
            self.odrzucone_pakiety += 1
            return None

        n = normalizuj(np.asarray(amplitudy, dtype=float)[k.maska])
        if n is None:
            return None

        self._okno.append(n)
        if len(self._okno) > k.okno:
            self._okno.popleft()
        if len(self._okno) < k.okno:
            return None

        # Cechy liczymy co `krok` pakietow, nie przy kazdym
        self._od_oceny += 1
        if self._od_oceny < k.krok:
            return None
        self._od_oceny = 0

        ruch, odchylenie = policz_cechy(np.array(self._okno), k.profil, k.odchylenie)
        self.wynik_ruchu = ruch / k.prog_ruchu
        self.wynik_odchylenia = odchylenie / k.prog_odchylenia

        if self.wynik_ruchu > 1.0:
            surowy = STAN_RUCH
        elif self.wynik_odchylenia > 1.0:
            surowy = STAN_BEZ_RUCHU
        else:
            surowy = STAN_PUSTO

        zdarzenie = self._histereza(surowy)
        self.historia.append(
            (teraz, self.wynik_ruchu, self.wynik_odchylenia, self.stan)
        )
        return zdarzenie

    def _histereza(self, surowy):
        """Zmienia stan dopiero po `potwierdzenia` zgodnych ocenach z rzedu."""
        if surowy == self.stan:
            self._kandydat = None
            self._licznik_kandydata = 0
            return None

        if surowy != self._kandydat:
            self._kandydat = surowy
            self._licznik_kandydata = 0
        self._licznik_kandydata += 1
        if self._licznik_kandydata < self.potwierdzenia:
            return None

        poprzedni = self.stan
        self.stan = surowy
        self._kandydat = None
        self._licznik_kandydata = 0
        return {
            "typ": "zmiana_stanu",
            "poprzedni": poprzedni,
            "stan": surowy,
            "wynik_ruchu": self.wynik_ruchu,
            "wynik_odchylenia": self.wynik_odchylenia,
        }
