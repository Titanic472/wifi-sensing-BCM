"""
Ocena wykrywania obecnosci na nagraniach (offline).

Odtwarza nagranie zrobione przez `analiza_danych.py --record` przez
DetektorObecnosci i porownuje jego decyzje z etykietami (prawdziwym stanem
pokoju) wpisanymi klawiszami 0/1/2 podczas nagrania.

Liczy:
- dokladnosc (3 klasy oraz obecnosc tak/nie), czulosc, specyficznosc,
- liczbe falszywych alarmow (wyjscie z PUSTO, gdy pokoj byl pusty)
  i ich czestosc na godzine pustego pokoju,
- pominiete wejscia oraz opoznienie wykrycia wejscia i wyjscia,
- macierz pomylek.

Bez dodatkowych opcji odtworzenie jest wierne przebiegowi na zywo (ta sama
kalibracja, te same parametry), a skrypt sprawdza, czy zmiany stanu wyszly
identyczne. Opcjami --window/--margin/--confirmations albo inna kalibracja
mozna sprawdzic, jak dzialalyby inne ustawienia na tych samych danych.

Przyklady:
    python ocena_nagrania.py nagrania/scenariusz_20261201_120000.tsv
    python ocena_nagrania.py "nagrania/*.tsv" --json wyniki.json --plot
    python ocena_nagrania.py nagranie.tsv --margin 2.0 --window 2
    python ocena_nagrania.py nagranie.tsv --calib-recording nagrania/pusty.tsv
"""

import argparse
import bisect
import glob
import json
import sys
from pathlib import Path

import numpy as np

from dane_csi import (
    TYP_LABEL,
    TYP_MARK,
    TYP_RAW,
    parsuj_linie_csi,
    rozbij_znacznik,
    wczytaj_nagranie,
)
from wykrywanie_obecnosci import (
    STAN_BEZ_RUCHU,
    STAN_PUSTO,
    STAN_RUCH,
    STANY_OBECNOSCI,
    DetektorObecnosci,
    Kalibracja,
)

for _stream in (sys.stdout, sys.stderr):
    try:
        _stream.reconfigure(encoding="utf-8", errors="replace")
    except Exception:
        pass

ETYKIETY = (STAN_PUSTO, STAN_BEZ_RUCHU, STAN_RUCH)
MAX_DT_S = 1.0  # przerwy dluzsze niz to nie licza sie do czasu oceny


# ------------------------------------------------------------- odtwarzanie

def zbuduj_detektor(metadane, args):
    """Parametry z nagrania, nadpisane opcjami z linii polecen."""
    parametry = DetektorObecnosci().parametry()
    parametry.update(metadane.get("detektor") or {})
    nadpisania = {
        "okno_s": args.window,
        "margines": args.margin,
        "potwierdzenia": args.confirmations,
        "percentyl": args.percentile,
    }
    nadpisane = False
    for klucz, wartosc in nadpisania.items():
        if wartosc is not None and wartosc != parametry.get(klucz):
            parametry[klucz] = wartosc
            nadpisane = True
    return DetektorObecnosci(**parametry), parametry, nadpisane


def amplitudy_z_wpisow(wpisy):
    """Wszystkie poprawne pakiety CSI z nagrania: lista (czas, amplitudy)."""
    wynik = []
    for t, typ, tresc in wpisy:
        if typ != TYP_RAW:
            continue
        linia = tresc.strip()
        if not linia.startswith("CSI,"):
            continue
        try:
            _, _, amplitudy = parsuj_linie_csi(linia)
        except (ValueError, IndexError):
            continue  # ucieta lub uszkodzona linia - tak samo jak na zywo
        wynik.append((t, amplitudy))
    return wynik


def kalibracja_z_nagrania(sciezka, detektor):
    """Kalibracja ze WSZYSTKICH pakietow nagrania pustego pokoju."""
    _, wpisy = wczytaj_nagranie(sciezka)
    pakiety = amplitudy_z_wpisow(wpisy)
    if len(pakiety) < 2:
        raise ValueError(f"{sciezka}: za malo pakietow CSI do kalibracji")
    czas_s = pakiety[-1][0] - pakiety[0][0]
    return detektor.policz_kalibracje([a for _, a in pakiety], czas_s)


def odtworz(sciezka, args):
    """
    Przepuszcza nagranie przez detektor.

    Returns:
        slownik z probkami (stan detektora po kazdym pakiecie), zmianami
        stanu, zmianami etykiet i przedzialami wylaczonymi z oceny.
    """
    metadane, wpisy = wczytaj_nagranie(sciezka)
    detektor, parametry, nadpisane = zbuduj_detektor(metadane, args)

    kalibracja_zewn = None
    if args.calibration:
        kalibracja_zewn = Kalibracja.wczytaj(args.calibration)
    elif args.calib_recording:
        kalibracja_zewn = kalibracja_z_nagrania(args.calib_recording, detektor)
    if kalibracja_zewn is not None:
        detektor.ustaw_kalibracje(kalibracja_zewn)
        nadpisane = True

    etykieta = None
    t_etykiety = None
    zmiany_etykiet = []      # (czas, etykieta) - tylko faktyczne zmiany
    probki = []              # (czas, etykieta, czas_zmiany_etykiety, stan, ruch, odchylenie)
    przejscia = []           # (czas, poprzedni, nowy) - z odtworzenia
    przejscia_na_zywo = []   # (czas, poprzedni, nowy) - zapisane na zywo
    wykluczone = []          # przedzialy kalibracji (czas na wyjscie + pomiar)
    bledy = []

    for t, typ, tresc in wpisy:
        if typ == TYP_LABEL:
            nowa = tresc.strip()
            if nowa != etykieta:
                etykieta = nowa
                t_etykiety = t
                zmiany_etykiet.append((t, etykieta))

        elif typ == TYP_MARK:
            nazwa, dane = rozbij_znacznik(tresc)
            if nazwa == "KALIBRACJA_START":
                koniec = t + detektor.opoznienie_kalibracji_s + detektor.czas_kalibracji_s
                wykluczone.append((t, koniec))
                if kalibracja_zewn is None:
                    detektor.rozpocznij_kalibracje(czas=t)
            elif nazwa == "KALIBRACJA_WCZYTANA" and kalibracja_zewn is None and dane:
                detektor.ustaw_kalibracje(Kalibracja.z_slownika(dane["kalibracja"]))
            elif nazwa == "STAN" and dane:
                przejscia_na_zywo.append((t, dane["poprzedni"], dane["stan"]))

        elif typ == TYP_RAW:
            linia = tresc.strip()
            if not linia.startswith("CSI,"):
                continue
            try:
                _, _, amplitudy = parsuj_linie_csi(linia)
            except (ValueError, IndexError):
                continue
            zdarzenie = detektor.dodaj_pakiet(amplitudy, czas=t)
            if zdarzenie:
                if zdarzenie["typ"] == "zmiana_stanu":
                    przejscia.append((t, zdarzenie["poprzedni"], zdarzenie["stan"]))
                elif zdarzenie["typ"] == "blad_kalibracji":
                    bledy.append(zdarzenie["opis"])
            probki.append((t, etykieta, t_etykiety, detektor.stan,
                           detektor.wynik_ruchu, detektor.wynik_odchylenia))

    return {
        "plik": str(sciezka),
        "opis": metadane.get("opis"),
        "parametry": parametry,
        "nadpisane": nadpisane,
        "start": wpisy[0][0] if wpisy else 0.0,
        "probki": probki,
        "przejscia": przejscia,
        "przejscia_na_zywo": przejscia_na_zywo,
        "zmiany_etykiet": zmiany_etykiet,
        "wykluczone": wykluczone,
        "bledy_kalibracji": bledy,
        "kalibracja": detektor.kalibracja,
    }


# ------------------------------------------------------------------ ocena

def ocen(odtw, tolerancja):
    """
    Surowe liczniki dla jednego nagrania (daja sie sumowac miedzy nagraniami).

    Probki tuz po zmianie etykiety (krocej niz `tolerancja` s) nie sa
    oceniane: detektor potrzebuje chwili (okno + potwierdzenia), a etykieta
    wpisywana reka tez nie jest idealnie w punkt.
    """
    probki = odtw["probki"]
    wykluczone = odtw["wykluczone"]
    zmiany = odtw["zmiany_etykiet"]
    czasy_zmian = [t for t, _ in zmiany]

    def wykluczony(t):
        return any(a <= t < b for a, b in wykluczone)

    def etykieta_w(t):
        i = bisect.bisect_right(czasy_zmian, t) - 1
        return zmiany[i] if i >= 0 else (None, None)

    # Macierz pomylek i czas oceny
    macierz = {e: {s: 0 for s in ETYKIETY} for e in ETYKIETY}
    czas_oceniany = 0.0
    czas_pusto = 0.0
    for i, (t, etykieta, t_etykiety, stan, _, _) in enumerate(probki):
        if etykieta not in ETYKIETY or stan not in ETYKIETY or wykluczony(t):
            continue
        if t_etykiety is not None and t - t_etykiety < tolerancja:
            continue
        macierz[etykieta][stan] += 1
        dt = min(probki[i + 1][0] - t, MAX_DT_S) if i + 1 < len(probki) else 0.0
        czas_oceniany += dt
        if etykieta == STAN_PUSTO:
            czas_pusto += dt

    # Falszywe alarmy: przejscie PUSTO -> obecnosc, gdy pokoj byl pusty
    falszywe = []
    for t, poprzedni, nowy in odtw["przejscia"]:
        if poprzedni != STAN_PUSTO or nowy not in STANY_OBECNOSCI:
            continue
        t_etykiety, etykieta = etykieta_w(t)
        if etykieta != STAN_PUSTO or wykluczony(t):
            continue
        if t_etykiety is not None and t - t_etykiety < tolerancja:
            continue
        falszywe.append(t)

    # Opoznienia: dla kazdej zmiany etykiety szukamy pierwszej probki,
    # w ktorej detektor doszedl do wlasciwego stanu (przed kolejna zmiana)
    koniec_nagrania = probki[-1][0] if probki else 0.0
    wynik = {
        "macierz": macierz,
        "czas_oceniany_s": czas_oceniany,
        "czas_pusto_s": czas_pusto,
        "falszywe_alarmy": len(falszywe),
        "czasy_falszywych_alarmow": falszywe,
        "wejscia": 0, "pominiete_wejscia": 0, "opoznienia_wykrycia": [],
        "wyjscia": 0, "niewygaszone_wyjscia": 0, "opoznienia_wygaszenia": [],
        "opoznienia_stanu": {e: [] for e in ETYKIETY},
        "nieosiagniete_stany": {e: 0 for e in ETYKIETY},
    }
    for i in range(1, len(zmiany)):
        t0, cel = zmiany[i]
        poprzednia = zmiany[i - 1][1]
        if cel not in ETYKIETY or poprzednia not in ETYKIETY or wykluczony(t0):
            continue
        t1 = zmiany[i + 1][0] if i + 1 < len(zmiany) else koniec_nagrania
        okno = [p for p in probki
                if t0 <= p[0] < t1 and p[3] in ETYKIETY and not wykluczony(p[0])]

        trafienie = next((p[0] for p in okno if p[3] == cel), None)
        if trafienie is None:
            wynik["nieosiagniete_stany"][cel] += 1
        else:
            wynik["opoznienia_stanu"][cel].append(trafienie - t0)

        if poprzednia == STAN_PUSTO and cel in STANY_OBECNOSCI:
            wynik["wejscia"] += 1
            w = next((p[0] for p in okno if p[3] in STANY_OBECNOSCI), None)
            if w is None:
                wynik["pominiete_wejscia"] += 1
            else:
                wynik["opoznienia_wykrycia"].append(w - t0)
        elif poprzednia in STANY_OBECNOSCI and cel == STAN_PUSTO:
            wynik["wyjscia"] += 1
            w = next((p[0] for p in okno if p[3] == STAN_PUSTO), None)
            if w is None:
                wynik["niewygaszone_wyjscia"] += 1
            else:
                wynik["opoznienia_wygaszenia"].append(w - t0)

    return wynik


def zsumuj(wyniki):
    """Laczy surowe liczniki z wielu nagran."""
    suma = {
        "macierz": {e: {s: 0 for s in ETYKIETY} for e in ETYKIETY},
        "czas_oceniany_s": 0.0, "czas_pusto_s": 0.0, "falszywe_alarmy": 0,
        "wejscia": 0, "pominiete_wejscia": 0, "opoznienia_wykrycia": [],
        "wyjscia": 0, "niewygaszone_wyjscia": 0, "opoznienia_wygaszenia": [],
        "opoznienia_stanu": {e: [] for e in ETYKIETY},
        "nieosiagniete_stany": {e: 0 for e in ETYKIETY},
    }
    for w in wyniki:
        for e in ETYKIETY:
            for s in ETYKIETY:
                suma["macierz"][e][s] += w["macierz"][e][s]
            suma["opoznienia_stanu"][e] += w["opoznienia_stanu"][e]
            suma["nieosiagniete_stany"][e] += w["nieosiagniete_stany"][e]
        for k in ("czas_oceniany_s", "czas_pusto_s", "falszywe_alarmy", "wejscia",
                  "pominiete_wejscia", "wyjscia", "niewygaszone_wyjscia"):
            suma[k] += w[k]
        suma["opoznienia_wykrycia"] += w["opoznienia_wykrycia"]
        suma["opoznienia_wygaszenia"] += w["opoznienia_wygaszenia"]
    return suma


def statystyki(wartosci):
    if not wartosci:
        return None
    a = np.array(wartosci)
    return {"n": int(a.size), "mediana_s": float(np.median(a)),
            "srednia_s": float(a.mean()), "max_s": float(a.max())}


def podsumuj(w):
    """Metryki pochodne z surowych licznikow."""
    m = w["macierz"]
    razem = sum(m[e][s] for e in ETYKIETY for s in ETYKIETY)
    poprawne = sum(m[e][e] for e in ETYKIETY)
    tp = sum(m[e][s] for e in STANY_OBECNOSCI for s in STANY_OBECNOSCI)
    fn = sum(m[e][STAN_PUSTO] for e in STANY_OBECNOSCI)
    fp = sum(m[STAN_PUSTO][s] for s in STANY_OBECNOSCI)
    tn = m[STAN_PUSTO][STAN_PUSTO]

    def iloraz(a, b):
        return a / b if b else None

    godziny_pusto = w["czas_pusto_s"] / 3600
    return {
        "probek_ocenianych": razem,
        "czas_oceniany_s": w["czas_oceniany_s"],
        "czas_pusto_s": w["czas_pusto_s"],
        "dokladnosc_3_klasy": iloraz(poprawne, razem),
        "dokladnosc_obecnosc": iloraz(tp + tn, razem),
        "czulosc_obecnosc": iloraz(tp, tp + fn),
        "specyficznosc_obecnosc": iloraz(tn, tn + fp),
        "falszywe_alarmy": w["falszywe_alarmy"],
        "falszywe_alarmy_na_godzine": iloraz(w["falszywe_alarmy"], godziny_pusto),
        "wejscia": w["wejscia"],
        "pominiete_wejscia": w["pominiete_wejscia"],
        "opoznienie_wykrycia": statystyki(w["opoznienia_wykrycia"]),
        "wyjscia": w["wyjscia"],
        "niewygaszone_wyjscia": w["niewygaszone_wyjscia"],
        "opoznienie_wygaszenia": statystyki(w["opoznienia_wygaszenia"]),
        "opoznienie_do_stanu": {e: statystyki(w["opoznienia_stanu"][e]) for e in ETYKIETY},
        "nieosiagniete_stany": w["nieosiagniete_stany"],
        "macierz_pomylek": m,
    }


# ------------------------------------------------------------------ wydruk

def _proc(x):
    return "brak danych" if x is None else f"{100 * x:.1f}%"


def _opozn(s):
    return "-" if s is None else f"mediana {s['mediana_s']:.1f} s, max {s['max_s']:.1f} s"


def wypisz(tytul, p, tolerancja):
    print(f"--- {tytul}")
    print(f"Oceniony czas: {p['czas_oceniany_s']:.0f} s "
          f"(w tym pusty pokoj {p['czas_pusto_s']:.0f} s), "
          f"pomijane {tolerancja:.1f} s po kazdej zmianie etykiety")
    if p["probek_ocenianych"] == 0:
        print("Brak probek do oceny (brak etykiet albo cale nagranie to kalibracja)")
        return
    print(f"Dokladnosc (3 klasy):        {_proc(p['dokladnosc_3_klasy'])}")
    print(f"Obecnosc tak/nie: dokladnosc {_proc(p['dokladnosc_obecnosc'])}, "
          f"czulosc {_proc(p['czulosc_obecnosc'])}, "
          f"specyficznosc {_proc(p['specyficznosc_obecnosc'])}")
    na_h = p["falszywe_alarmy_na_godzine"]
    print(f"Falszywe alarmy:             {p['falszywe_alarmy']}"
          + ("" if na_h is None else f" ({na_h:.1f} na godzine pustego pokoju)"))
    print(f"Wejscia wykryte:             {p['wejscia'] - p['pominiete_wejscia']}/{p['wejscia']}"
          f" ({_opozn(p['opoznienie_wykrycia'])})")
    print(f"Wyjscia wygaszone:           {p['wyjscia'] - p['niewygaszone_wyjscia']}/{p['wyjscia']}"
          f" ({_opozn(p['opoznienie_wygaszenia'])})")
    for e in ETYKIETY:
        s = p["opoznienie_do_stanu"][e]
        osiagniete = 0 if s is None else s["n"]
        wszystkie = osiagniete + p["nieosiagniete_stany"][e]
        if wszystkie:
            print(f"Czas dojscia do {e:<19} {osiagniete}/{wszystkie} ({_opozn(s)})")

    m = p["macierz_pomylek"]
    print("Macierz pomylek (wiersz = prawda, kolumna = detektor, liczba probek):")
    print(" " * 20 + "".join(f"{s:>20}" for s in ETYKIETY))
    for e in ETYKIETY:
        print(f"{e:<20}" + "".join(f"{m[e][s]:>20}" for s in ETYKIETY))


def wypisz_naglowek(odtw):
    print(f"\n=== {odtw['plik']}")
    if odtw["opis"]:
        print(f"Opis: {odtw['opis']}")
    pr = odtw["parametry"]
    print(f"Parametry: okno {pr['okno_s']} s, margines {pr['margines']}, "
          f"percentyl {pr['percentyl']}, potwierdzenia {pr['potwierdzenia']}"
          + (" (NADPISANE)" if odtw["nadpisane"] else " (jak na zywo)"))
    k = odtw["kalibracja"]
    if k is not None:
        print(f"Kalibracja: {k.pakiety_na_s:.1f} pakietow/s, okno {k.okno} pakietow, "
              f"progi: ruch {k.prog_ruchu:.4f}, odchylenie {k.prog_odchylenia:.3f}")
    for opis in odtw["bledy_kalibracji"]:
        print(f"[BLAD KALIBRACJI] {opis}")
    if not odtw["zmiany_etykiet"]:
        print("[UWAGA] Nagranie nie ma etykiet - nie da sie policzyc skutecznosci")

    if not odtw["nadpisane"]:
        # Kontrola: odtworzenie powinno dac dokladnie te same zmiany stanu
        zgodne = odtw["przejscia"] == odtw["przejscia_na_zywo"]
        print(f"Zgodnosc z przebiegiem na zywo: {'TAK' if zgodne else 'NIE'} "
              f"({len(odtw['przejscia'])} zmian stanu w odtworzeniu, "
              f"{len(odtw['przejscia_na_zywo'])} na zywo)")


# ------------------------------------------------------------------ wykres

def zapisz_wykres(odtw, ocena, sciezka):
    import matplotlib
    matplotlib.use("Agg")
    import matplotlib.pyplot as plt

    probki = odtw["probki"]
    if not probki:
        return None
    t0 = odtw["start"]
    poziom = {STAN_PUSTO: 0, STAN_BEZ_RUCHU: 1, STAN_RUCH: 2}
    t = np.array([p[0] - t0 for p in probki])
    prawda = [poziom.get(p[1], np.nan) for p in probki]
    detektor = [poziom.get(p[3], np.nan) for p in probki]

    fig, (ax1, ax2) = plt.subplots(2, 1, figsize=(14, 7), sharex=True)
    for a, b in odtw["wykluczone"]:
        for ax in (ax1, ax2):
            ax.axvspan(a - t0, b - t0, color="tab:blue", alpha=0.1)
    ax1.step(t, prawda, where="post", color="k", linewidth=3, alpha=0.4,
             label="Etykieta (prawda)")
    ax1.step(t, detektor, where="post", color="tab:red", linewidth=1.5,
             label="Detektor")
    for tf in ocena["czasy_falszywych_alarmow"]:
        ax1.axvline(tf - t0, color="tab:red", linestyle=":", alpha=0.8)
    ax1.set_yticks(list(poziom.values()), list(poziom.keys()))
    ax1.set_ylim(-0.5, 2.5)
    ax1.legend(loc="upper left")
    ax1.set_title(f"{Path(odtw['plik']).name}  (niebieskie tlo = kalibracja, "
                  f"kropkowane = falszywe alarmy)")
    ax1.grid(True, alpha=0.3)

    ax2.plot(t, [p[4] for p in probki], color="tab:red", label="Ruch")
    ax2.plot(t, [p[5] for p in probki], color="tab:orange",
             label="Odchylenie od pustego pokoju")
    ax2.axhline(1.0, color="k", linestyle="--", alpha=0.7, label="Prog")
    ax2.set_ylabel("Wartosc / prog")
    ax2.set_xlabel("Czas od poczatku nagrania (s)")
    ax2.set_ylim(bottom=0)
    ax2.legend(loc="upper left")
    ax2.grid(True, alpha=0.3)

    fig.tight_layout()
    sciezka = Path(sciezka)
    sciezka.parent.mkdir(parents=True, exist_ok=True)
    fig.savefig(sciezka, dpi=120)
    plt.close(fig)
    return sciezka


# ------------------------------------------------------------------- main

def rozwin_sciezki(wzorce):
    """Rozwija wzorce typu nagrania/*.tsv (PowerShell i cmd tego nie robia)."""
    sciezki = []
    for wzorzec in wzorce:
        if any(z in wzorzec for z in "*?["):
            sciezki += sorted(glob.glob(wzorzec))
        else:
            sciezki.append(wzorzec)
    return [Path(s) for s in sciezki]


def main():
    parser = argparse.ArgumentParser(
        description="Ocena wykrywania obecnosci na nagraniach z analiza_danych.py --record")
    parser.add_argument("nagrania", nargs="+",
                        help="Pliki nagran (.tsv), mozna podac wzorzec np. \"nagrania/*.tsv\"")
    kal = parser.add_mutually_exclusive_group()
    kal.add_argument("--calibration", default=None,
                     help="Uzyj tej kalibracji (JSON) zamiast kalibracji z nagrania")
    kal.add_argument("--calib-recording", default=None,
                     help="Skalibruj na calym innym nagraniu (pustego pokoju)")
    parser.add_argument("--window", type=float, default=None, help="Nadpisz dlugosc okna (s)")
    parser.add_argument("--margin", type=float, default=None, help="Nadpisz margines progow")
    parser.add_argument("--confirmations", type=int, default=None,
                        help="Nadpisz liczbe potwierdzen")
    parser.add_argument("--percentile", type=float, default=None,
                        help="Nadpisz percentyl szumu z kalibracji")
    parser.add_argument("--tolerance", type=float, default=3.0,
                        help="Ile sekund po zmianie etykiety nie oceniac (domyslnie 3)")
    parser.add_argument("--json", default=None, help="Zapisz wyniki do pliku JSON")
    parser.add_argument("--plot", action="store_true",
                        help="Zapisz wykres <nagranie>_ocena.png obok kazdego nagrania")
    args = parser.parse_args()

    sciezki = rozwin_sciezki(args.nagrania)
    if not sciezki:
        print("Nie znaleziono nagran")
        return 1

    wyniki = {}
    surowe = []
    for sciezka in sciezki:
        try:
            odtw = odtworz(sciezka, args)
        except (OSError, ValueError) as e:
            print(f"\n[BLAD] {sciezka}: {e}")
            continue
        ocena = ocen(odtw, args.tolerance)
        podsumowanie = podsumuj(ocena)
        wypisz_naglowek(odtw)
        wypisz("Wyniki", podsumowanie, args.tolerance)
        if args.plot:
            png = zapisz_wykres(odtw, ocena, sciezka.with_name(sciezka.stem + "_ocena.png"))
            if png:
                print(f"Wykres: {png}")
        surowe.append(ocena)
        wyniki[str(sciezka)] = {
            "opis": odtw["opis"],
            "parametry": odtw["parametry"],
            "parametry_nadpisane": odtw["nadpisane"],
            "zgodnosc_z_przebiegiem_na_zywo":
                None if odtw["nadpisane"] else odtw["przejscia"] == odtw["przejscia_na_zywo"],
            "wyniki": podsumowanie,
        }

    razem = None
    if len(surowe) > 1:
        razem = podsumuj(zsumuj(surowe))
        print()
        wypisz(f"RAZEM ({len(surowe)} nagran)", razem, args.tolerance)

    if args.json:
        with open(args.json, "w", encoding="utf-8") as f:
            json.dump({"tolerancja_s": args.tolerance, "nagrania": wyniki, "razem": razem},
                      f, indent=2, ensure_ascii=False)
        print(f"\nWyniki zapisano w {args.json}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
