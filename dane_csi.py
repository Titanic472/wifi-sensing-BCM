"""
Format danych: parsowanie linii CSI z odbiornika oraz zapis/odczyt nagran.

Plik nagrania (.tsv, UTF-8) wyglada tak:

    # WIFI-CSI-NAGRANIE v1
    # {"start": "...", "port": "COM4", "detektor": {...}, ...}
    1733059200.123456<TAB>LABEL<TAB>PUSTO
    1733059200.150001<TAB>RAW<TAB>CSI,12345,3,-7,...
    1733059200.150120<TAB>RAW<TAB>RSSI,12345,-40
    1733059200.201000<TAB>RAW<TAB>[CSI_RECEIVER] STAT: ...
    1733059201.000000<TAB>MARK<TAB>KALIBRACJA_START

Kolumny: czas komputera (s od 1970, 6 miejsc po przecinku), typ wpisu, tresc.
Typy wpisow:
- RAW   - surowa linia z portu szeregowego, dokladnie tak jak przyszla
          (CSI, RSSI, logi ESP32, takze uciete linie przy podlaczeniu)
- LABEL - prawdziwy stan pomieszczenia od tego momentu (etykieta
          wpisywana recznie podczas nagrania)
- MARK  - znacznik z programu, np. start kalibracji; po nazwie moze byc
          spacja i JSON z danymi
"""

import json
import threading
import time
from pathlib import Path

import numpy as np

NAGLOWEK = "# WIFI-CSI-NAGRANIE v1"

TYP_RAW = "RAW"
TYP_LABEL = "LABEL"
TYP_MARK = "MARK"


def czas_teraz():
    """
    Czas komputera zaokraglony do mikrosekund.

    Zaokraglamy, zeby czas zapisany w nagraniu (6 miejsc po przecinku) byl
    dokladnie ta sama liczba, ktora dostal detektor na zywo. Dzieki temu
    odtworzenie nagrania daje identyczne decyzje jak na zywo.
    """
    return round(time.time(), 6)


def parsuj_linie_csi(linia):
    """
    Parsuje linie w formacie CSI,znacznik_czasu_ms,v1,v2,...

    Wartosci to int8 z bufora CSI ESP32, parami (ESP32 podaje [im, re];
    dla amplitudy kolejnosc nie ma znaczenia).

    Returns:
        (znacznik_czasu_ms, surowe_wartosci, amplitudy)

    Raises:
        ValueError: gdy linia jest niepelna albo uszkodzona
    """
    czesci = linia.split(",")
    if len(czesci) < 3 or czesci[0] != "CSI":
        raise ValueError("to nie jest pelna linia CSI")

    znacznik = int(czesci[1])
    wartosci = np.array([int(x) for x in czesci[2:]])

    pary = wartosci[: len(wartosci) // 2 * 2].reshape(-1, 2).astype(float)
    amplitudy = np.sqrt((pary ** 2).sum(axis=1))
    return znacznik, wartosci, amplitudy


class Nagrywarka:
    """
    Zapisuje surowe linie z portu, etykiety i znaczniki do pliku nagrania.
    Bezpieczna watkowo.
    """

    def __init__(self, sciezka, metadane=None, etykieta=None):
        self.sciezka = Path(sciezka)
        self.sciezka.parent.mkdir(parents=True, exist_ok=True)
        self._plik = open(self.sciezka, "w", encoding="utf-8", newline="\n")
        self._lock = threading.Lock()
        self._ostatni_flush = time.monotonic()
        self.etykieta = None
        self.liczba_linii = 0

        meta = dict(metadane or {})
        self._plik.write(NAGLOWEK + "\n")
        self._plik.write("# " + json.dumps(meta, ensure_ascii=False) + "\n")
        if etykieta is not None:
            self.ustaw_etykiete(etykieta)

    def _wpisz(self, czas, typ, tresc):
        # Tabulator i nowa linia rozbilyby format - zamieniamy na spacje
        tresc = tresc.replace("\t", " ").replace("\r", " ").replace("\n", " ")
        with self._lock:
            if self._plik.closed:
                return
            self._plik.write(f"{czas:.6f}\t{typ}\t{tresc}\n")
            self.liczba_linii += 1
            # Zapis na dysk co ok. 1 s - przy awarii tracimy najwyzej tyle
            if time.monotonic() - self._ostatni_flush > 1.0:
                self._plik.flush()
                self._ostatni_flush = time.monotonic()

    def zapisz_linie(self, linia, czas=None):
        """Surowa linia z portu szeregowego."""
        self._wpisz(czas_teraz() if czas is None else czas, TYP_RAW, linia)

    def ustaw_etykiete(self, etykieta, czas=None):
        """Prawdziwy stan pomieszczenia od tej chwili."""
        self.etykieta = etykieta
        self._wpisz(czas_teraz() if czas is None else czas, TYP_LABEL, etykieta)

    def znacznik(self, nazwa, dane=None, czas=None):
        """Znacznik programu, np. KALIBRACJA_START."""
        tresc = nazwa if dane is None else f"{nazwa} {json.dumps(dane, ensure_ascii=False)}"
        self._wpisz(czas_teraz() if czas is None else czas, TYP_MARK, tresc)

    def zamknij(self):
        with self._lock:
            if not self._plik.closed:
                self._plik.close()


def wczytaj_nagranie(sciezka):
    """
    Wczytuje plik nagrania.

    Returns:
        (metadane: dict, wpisy: lista (czas, typ, tresc) w kolejnosci z pliku)
    """
    metadane = {}
    wpisy = []
    with open(Path(sciezka), encoding="utf-8") as f:
        pierwsza = f.readline().rstrip("\n")
        if pierwsza != NAGLOWEK:
            raise ValueError(f"{sciezka}: to nie jest plik nagrania ({pierwsza[:40]!r})")
        for linia in f:
            linia = linia.rstrip("\n")
            if not linia:
                continue
            if linia.startswith("# "):
                try:
                    metadane.update(json.loads(linia[2:]))
                except json.JSONDecodeError:
                    pass
                continue
            czesci = linia.split("\t", 2)
            if len(czesci) != 3:
                continue  # uszkodzona linia (np. przerwany zapis)
            try:
                czas = float(czesci[0])
            except ValueError:
                continue
            wpisy.append((czas, czesci[1], czesci[2]))
    return metadane, wpisy


def rozbij_znacznik(tresc):
    """'NAZWA {json}' -> (NAZWA, dict albo None)."""
    nazwa, _, reszta = tresc.partition(" ")
    if not reszta:
        return nazwa, None
    try:
        return nazwa, json.loads(reszta)
    except json.JSONDecodeError:
        return nazwa, None
