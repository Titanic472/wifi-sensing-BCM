# wifi-sensing-BCM
wifi sensing project for best coding marathon


libki:
esp-csi
git clone https://github.com/espressif/esp-csi

## Wifi Sensing - analiza CSI (Python)

Program czyta dane CSI z odbiornika ESP32, wykrywa obecnosc w pomieszczeniu i pozwala nagrywac oraz oceniac skutecznosc detektora. Ten sam kod dziala na zywo, na nagraniach i na symulatorze.

### Instalacja

Polecenia uruchamiaj z katalogu glownego repozytorium (pakiet `wifi_sensing` nie jest instalowany do systemu).

Windows (PowerShell):

```powershell
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -r requirements.txt
.\.venv\Scripts\python.exe -m pip install -r requirements-dev.txt   # tylko do testow
```

Linux / macOS:

```bash
python3 -m venv .venv
.venv/bin/python -m pip install -r requirements.txt
.venv/bin/python -m pip install -r requirements-dev.txt             # tylko do testow
```

Zalecany Python 3.11 lub nowszy. Na starszych wersjach instalowany jest `tomli` (patrz tabela zaleznosci).

Do uruchomienia `demo_visualiser/app.py` potrzebny jest `tkinter`, ktory jest czescia interpretera Pythona, a nie pakietem pip. Na Ubuntu/Debian zainstaluj go poleceniem `sudo apt install python3-tk`; na macOS z Pythonem z Homebrew uzyj `brew install python-tk@<wersja>`. Dostepnosc mozna sprawdzic poleceniem `python -c "import tkinter"`.

### Szybki start bez sprzetu

```powershell
python -m wifi_sensing simulate
python -m wifi_sensing simulate --no-gui --speed 10 --duration 100 --record demo
```

Pierwsza komenda otwiera okno wykresow. Druga dziala bez okna i bez czekania w czasie rzeczywistym: `--speed 10` przyspiesza symulacje 10 razy, `--duration 100` konczy po 100 s symulowanego czasu, a `--record demo` zapisuje nagranie do `nagrania/`.

### Praca z plytkami

Firmware nadajnika i odbiornika jest w `esp-idf/` (kompilacja i wgrywanie: `esp-idf/README.md`).

Odbiornik ESP32 podlacz kablem USB z transmisja danych i podaj jego port szeregowy:

```powershell
python -m wifi_sensing monitor --port COM3                  # Windows
python -m wifi_sensing monitor --port /dev/ttyUSB0          # Linux
python -m wifi_sensing monitor --port /dev/cu.usbserial-XXXX  # macOS (np. cu.usbserial-* albo cu.SLAB_USBtoUART)
```

Port mozna tez wpisac na stale jako `port` w sekcji `[serial]` pliku konfiguracji (patrz "Konfiguracja"). Gdy nie ma go ani tam, ani w `--port`, program wypisuje dostepne porty i konczy. Na kazdym systemie mozna je sprawdzic poleceniem `python -m serial.tools.list_ports -v`.

Predkosc portu to domyslnie 921600 bodow, tak jak w odbiorniku (`esp-idf/odbiornik/sdkconfig.defaults`). Zmiana po jednej stronie wymaga zmiany po drugiej (`--baudrate` albo `[serial] baudrate`). Pierwsze linie po starcie plytki (ROM ESP32 nadaje na 115200) pojawiaja sie w konsoli jako nieczytelne `[ESP32] ...`; to normalne.

Przebieg:

1. **Kalibracja.** Przez 10 s (`--calib-delay`) mozna wyjsc z pokoju, potem 30 s (`--calib-seconds`) program mierzy pusty pokoj. Na tej podstawie ustawiane sa progi.
2. **Detekcja.** Program pokazuje jeden z trzech stanow:
   - `PUSTO`
   - `OBECNOSC_RUCH`
   - `OBECNOSC_BEZ_RUCHU`

Gdy program nie nadaza czytac danych z odbiornika, konsola pokazuje `[UWAGA] Program nie nadaza za odbiornikiem` (opoznienie wzgledem czasu ESP32 ponad 1 s). Stan i etykiety sa wtedy przesuniete w czasie wzgledem tego, co dzieje sie w pokoju.

Kalibracje zapisane przez wczesniejsze wersje programu (inna normalizacja i cechy) sa odrzucane z komunikatem: trzeba skalibrowac od nowa.

### Przetwarzanie sygnalu

1. **Maska podnosnych** (`subcarrier_mask`): zostaja ramki o najczestszej dlugosci i podnosne niezerowe w ponad 90% pakietow kalibracji. Dwie pierwsze podnosne bufora sa zawsze pomijane (na ESP32 pierwsze 4 bajty CSI sa nieprawidlowe).
2. **Normalizacja AGC** (`agc_normalization`): amplitudy kazdego pola LTF (LLTF i HT-LTF, po 64 podnosne) sa dzielone przez srednia tego pola w danym pakiecie. Normalizacja calego pakietu naraz nie wystarcza: w nagraniach z ESP32 stosunek sredniej HT-LTF do LLTF przeskakuje z pakietu na pakiet miedzy ok. 1,9 a 0,95, a to zmienia ksztalt profilu jak ruch czlowieka.
3. **Cechy w oknie** (domyslnie 1 s pakietow):
   - ruch: odporne odchylenie w czasie (MAD) na kazdej podnosnej, srednio po podnosnych; pojedynczy znieksztalcony pakiet go nie podbija,
   - odchylenie od pustego pokoju: roznica sredniego profilu w oknie i profilu z kalibracji, w jednostkach odchylenia z kalibracji.
4. **Progi**: percentyl cech z kalibracji (`percentile`, domyslnie 99) razy margines (`margin`, domyslnie 1,5). Ruch ponad progiem daje `OBECNOSC_RUCH`, w przeciwnym razie odchylenie ponad progiem daje `OBECNOSC_BEZ_RUCHU`. Zmiana stanu wymaga `confirmations` (domyslnie 3) zgodnych ocen z rzedu.

Klawisze w oknie wykresow:

- `k`: ponowna kalibracja
- `0`, `1`, `2`: etykieta prawdziwego stanu pokoju (pusto / ruch / bez ruchu)

Wyniki zapisywane sa w folderach:

- `zdarzenia/`: zmiany stanu i alarmy (JSON)
- `kalibracje/`: kalibracje (JSON). Mozna je wczytac ponownie opcja `--load-calibration kalibracje/<plik>.json`
- `nagrania/`: nagrania (patrz nizej)

Opcja `--no-gui` wylacza okno wykresow i zostawia sam wynik w konsoli.

### Nagrywanie i etykiety

`--record NAZWA` zapisuje kazda surowa linie z odbiornika (CSI, RSSI, logi), etykiety i znaczniki kalibracji do `nagrania/NAZWA_<data>.tsv`. Bez nazwy plik nazywa sie `nagranie_<data>.tsv`.

```powershell
python -m wifi_sensing monitor --port COM3 --record wejscie_wyjscie --note "2 osoby, bez zaklocen"
```

- `--note TEKST`: opis scenariusza zapisywany w nagraniu
- `--label STAN`: poczatkowa etykieta prawdziwego stanu (`PUSTO`, `OBECNOSC_RUCH`, `OBECNOSC_BEZ_RUCHU`)
- klawisze `0`, `1`, `2` w czasie nagrywania: zmiana etykiety, gdy zmienia sie prawdziwy stan pokoju

Etykiety sa potrzebne do oceny: bez nich nie ma z czym porownac decyzji detektora.

### Ocena skutecznosci

```powershell
python -m wifi_sensing evaluate "nagrania/*.tsv" --json wyniki.json --plot
python -m wifi_sensing evaluate nagrania/x.tsv --margin 2 --window 2
python -m wifi_sensing evaluate nagrania/x.tsv --calib-recording nagrania/pusty.tsv
```

Najwazniejsze opcje:

- `--calibration PLIK.json`: uzyj tej kalibracji zamiast kalibracji z nagrania
- `--calib-recording PLIK.tsv`: skalibruj na calym innym nagraniu pustego pokoju
- `--window`, `--margin`, `--confirmations`, `--percentile`: nadpisz parametry detektora obecnosci
- `--tolerance S`: ile sekund po zmianie etykiety nie oceniac (domyslnie 3 s)
- `--json PLIK`: zapisz wyniki do JSON
- `--plot` / `--plot-dir FOLDER`: zapisz wykres `<nagranie>_ocena.png`

Znaczenie metryk:

- **dokladnosc 3 klasy** (`accuracy_3class`): odsetek probek, w ktorych stan (pusto / ruch / bez ruchu) zostal rozpoznany poprawnie
- **dokladnosc obecnosci** (`accuracy_presence`): to samo, ale liczy sie tylko obecnosc tak/nie
- **czulosc** (`sensitivity`): jaki odsetek probek z obecnoscia wykryto
- **specyficznosc** (`specificity`): jaki odsetek probek z pustym pokojem nie wywolal alarmu
- **falszywe alarmy**: liczba alarmow w pustym pokoju, lacznie i na godzine pustego pokoju
- **pominiete wejscia**: wejscia, ktorych detektor nie zauwazyl
- **opoznienia**: czas od zmiany stanu do jego wykrycia (mediana, srednia, maksimum)
- **tolerancja** (`--tolerance`): czas po zmianie etykiety, w ktorym probki nie sa oceniane
- **macierz pomylek**: zestawienie etykiety z decyzja detektora

Sprawdzenie zgodnosci: gdy parametry i kalibracja nie sa nadpisane, ocena odtwarza nagranie i porownuje zmiany stanu z tym, co program zapisal na zywo. W naglowku raportu pojawia sie wtedy `Zgodnosc z przebiegiem na zywo: TAK` albo `NIE`. Przy nadpisanych parametrach wynik nie jest liczony.

### Eksperymenty (R&D)

```powershell
python -m wifi_sensing experiment "nagrania/*.tsv" --grid detectors.presence.margin=1.5,2,3 --grid detectors.presence.window_s=1,2 --out-md wyniki.md --out-csv wyniki.csv --json wyniki.json
```

- `--grid KLUCZ=W1,W2,...`: klucz konfiguracji i wartosci do sprawdzenia. Opcje mozna powtarzac, a program sprawdza wszystkie kombinacje.
- `--calibration` / `--calib-recording` / `--tolerance`: jak w `evaluate`
- `--out-md`, `--out-csv`, `--json`: zapis tabeli (Markdown, CSV) i pelnych wynikow

Tabele w Markdown mozna wkleic do README jako wyniki eksperymentu.

### Konfiguracja

Ustawienia domyslne sa w `configs/default.toml`. Wlasny plik z wybranymi kluczami podaje sie opcja `--config`:

```powershell
python -m wifi_sensing monitor --port COM3 --config moja_konfiguracja.toml
```

Kolejnosc (kazda kolejna warstwa nadpisuje poprzednia):

1. wartosci domyslne w `wifi_sensing/config.py`
2. `configs/default.toml`
3. plik podany przez `--config` (moze zawierac tylko czesc kluczy)
4. opcje z linii polecen

### Testy

```powershell
python -m pytest -q
python -m pytest -q -m "not slow"
```

Testy `slow` dzialaja w czasie rzeczywistym (kilkanascie sekund). Nagrania wzorcowe w `tests/data/` (syntetyczne, z symulatora) sluza do testow regresji. Nie regeneruj ich (`tests/make_golden.py`, ok. 5 min), chyba ze zespol zdecyduje, ze zachowanie detektora ma sie zmienic. Ostatnio przegenerowane po zmianie cechy ruchu na MAD.

### Zaleznosci i licencje

| Biblioteka | Link | Licencja |
| --- | --- | --- |
| numpy | [numpy.org](https://numpy.org) | BSD-3-Clause |
| matplotlib | [matplotlib.org](https://matplotlib.org) | Matplotlib License (PSF-based, zgodna z BSD) |
| pyserial | [github.com/pyserial/pyserial](https://github.com/pyserial/pyserial) | BSD-3-Clause |
| tomli | [github.com/hukkin/tomli](https://github.com/hukkin/tomli) | MIT; tylko Python < 3.11 |
| pytest | [pytest.org](https://pytest.org) | MIT; tylko zaleznosci deweloperskie |

### Struktura kodu

Szczegolowy opis architektury: `docs/ARCHITEKTURA.md`.

- `wifi_sensing/`: pakiet (`python -m wifi_sensing`)
  - `cli.py`: opcje linii polecen i polecenia `monitor`, `simulate`, `evaluate`, `experiment`
  - `app.py`: skladanie monitoringu na zywo, nagrywania i odtwarzania
  - `pipeline.py`: przetwarzanie ramek: filtry, detektory, kalibracja
  - `events.py`: zdarzenia i odbiorcy (konsola, JSON, alarm, nagrywanie)
  - `sources.py`: zrodla danych (port szeregowy, nagranie, symulator)
  - `formats.py`: parser linii CSI, zapis i odczyt nagran i kalibracji
  - `model.py`: typy danych (ramka, zdarzenie, stany, komendy)
  - `config.py`: konfiguracja i wczytanie TOML
  - `filters.py`: filtry sygnalu (maska podnosnych, normalizacja AGC)
  - `detectors/`: detektory (`presence.py` obecnosc)
  - `evaluation/`: ocena i eksperymenty (`replay.py`, `metrics.py`, `report.py`, `plots.py`, `experiments.py`, `commands.py`)
  - `simulator.py`: syntetyczny generator CSI
  - `gui.py`: wykresy na zywo (matplotlib)
- `configs/default.toml`: domyslna konfiguracja
- `tests/`: testy `pytest` i nagrania wzorcowe
- `esp-idf/`: firmware ESP32 (ESP-IDF) nadajnika i odbiornika, opis w `esp-idf/README.md`
- `kosz/`: nieuzywane pliki

## Panel webowy (frontend)

Szybki panel w przegladarce (styl liquid glass), zamiennik okna wykresow matplotlib. Frontend jest w `frontend/` i korzysta z pakietu `wifi_sensing` jako biblioteki; backend sie nie zmienia, a `python -m wifi_sensing ...` dziala jak dotad. Bez nowych zaleznosci (biblioteka standardowa Pythona + HTML/CSS/JS bez budowania).

```bash
python -m frontend simulate                     # symulator, otwiera przegladarke
python -m frontend monitor --port /dev/ttyUSB0  # na zywo z odbiornika (Windows: --port COM3)
```

Opcje sa takie same jak w `python -m wifi_sensing monitor/simulate` (np. `--record`, `--load-calibration`, `--speed`), a do tego:

- `--http-port PORT`: port panelu (domyslnie 8080)
- `--http-host ADRES`: domyslnie `127.0.0.1`; `0.0.0.0` udostepnia panel w sieci lokalnej (np. na telefonie)
- `--no-browser` (albo `--no-gui`): nie otwieraj przegladarki automatycznie
- `--torch-port PORT`: port strony latarki telefonu (domyslnie 8765)
- `--no-torch`: nie uruchamiaj latarki telefonu

Panel steruje tez latarka telefonu (`phone_torch.py`, patrz "Phone torch"): gdy detektor wykryje czlowieka (`OBECNOSC_RUCH` albo `OBECNOSC_BEZ_RUCHU`), latarka zapala sie od razu. Gdy nikogo nie ma (takze w czasie kalibracji), latarka gasnie po 10 s od ostatniej obecnosci, jesli nikt sie w tym czasie nie pojawi. Czas liczony jest z backendu, wiec w symulatorze z `--speed` skaluje sie razem z reszta. Telefon podlacza sie tak samo jak przy `phone_torch.py`: `adb reverse tcp:8765 tcp:8765`, potem `http://localhost:8765` w Chrome i **Start**. Strona latarki uzywa tego samego adresu co panel (`--http-host`).

Panel pokazuje stan (PUSTO / RUCH / BEZ RUCHU) i postep kalibracji, wykres ruchu i odchylenia wzgledem progu, przewijany spektrogram CSI z ostatnich 30 s, telemetrie (pakiety/s, RSSI, ramki, opoznienie odbioru) i log zdarzen. Klawisze jak w oknie wykresow: `k` = kalibracja, `0`/`1`/`2` = etykieta pusto / ruch / bez ruchu (sa tez przyciski).

Testy panelu: `python -m pytest -q frontend/tests`.

## Demo visualiser

A window whose background is white when someone is present (`anybody_here = True`) and black otherwise:

```bash
python demo_visualiser/app.py
```

## Phone torch (demo alarm light)

`phone_torch.py` turns an Android phone's torch on and off from Python. It uses only the Python standard library. The phone runs a web page (`torch.html`) in Chrome, connected to the laptop over USB.

1. On the phone, enable **Developer options → USB debugging** and plug it into the laptop.
2. Install `adb` from [Android SDK Platform-Tools](https://developer.android.com/tools/releases/platform-tools) (a tool used for setup; not a code dependency).
3. Forward the port over USB (repeat after every replug):
   ```
   adb reverse tcp:8765 tcp:8765
   ```
4. Start the app:
   ```
   python phone_torch.py
   ```
5. In Chrome on the phone open `http://localhost:8765`, tap **Start** and allow camera access.
6. Press **Space** in the terminal to toggle `anybody_here` (torch on/off), **q** to quit. The screen also turns red while the torch is on.

The web panel (`python -m frontend ...`) starts this server itself and drives the torch from the presence detector: on as soon as someone is detected, off after 10 s with nobody present (see "Panel webowy"). Steps 1–3 and 5 are the same; skip step 4.

From other code, the torch follows the `anybody_here` flag:

```python
from phone_torch import PhoneTorch

torch = PhoneTorch()
torch.start()               # port 8765 by default
torch.anybody_here = True   # torch ON
torch.anybody_here = False  # torch OFF
```

Use `localhost` through `adb reverse`, not the laptop's IP address: Chrome only allows camera (and therefore torch) access on secure origins, and `localhost` counts as one.
Space toggles `anybody_here` for testing without hardware; Esc closes the window.

## Dependencies and licenses

### Python packages (`requirements.txt`)

| Library | Version tested | License |
|---|---|---|
| [NumPy](https://github.com/numpy/numpy) | 2.5.5 | BSD-3-Clause (bundled parts: 0BSD, MIT, Zlib, CC0-1.0) |
| [Matplotlib](https://github.com/matplotlib/matplotlib) | 3.11.2 | [Matplotlib License](https://matplotlib.org/stable/project/license.html) (PSF-based, BSD-compatible) |
| [pySerial](https://github.com/pyserial/pyserial) | 3.5 | BSD-3-Clause |

Installed automatically as dependencies of Matplotlib:

| Library | Version tested | License |
|---|---|---|
| [contourpy](https://github.com/contourpy/contourpy) | 1.4.0 | BSD-3-Clause |
| [cycler](https://github.com/matplotlib/cycler) | 0.12.1 | BSD-3-Clause |
| [fontTools](https://github.com/fonttools/fonttools) | 4.69.1 | MIT |
| [kiwisolver](https://github.com/nucleic/kiwi) | 1.5.1 | BSD-3-Clause |
| [packaging](https://github.com/pypa/packaging) | 26.4 | Apache-2.0 OR BSD-2-Clause |
| [Pillow](https://github.com/python-pillow/Pillow) | 13.0.0 | MIT-CMU |
| [pyparsing](https://github.com/pyparsing/pyparsing) | 3.3.3 | MIT |
| [python-dateutil](https://github.com/dateutil/dateutil) | 4.0.0 | BSD-3-Clause |
| [tzdata](https://github.com/python/tzdata) | 2026.6 | Apache-2.0 |

### Python standard library

| Component | License |
|---|---|
| [Python](https://www.python.org/) (incl. `tkinter`) | [PSF License](https://docs.python.org/3/license.html) |
| [Tcl/Tk](https://www.tcl-lang.org/) (used by `tkinter`) | [Tcl/Tk License](https://www.tcl-lang.org/software/tcltk/license.html) (BSD-style) |

### ESP32 firmware

| Library | License |
|---|---|
| [ESP-IDF](https://github.com/espressif/esp-idf) (`esp_wifi`, `esp_now`, FreeRTOS, …) | Apache-2.0 |
| [esp-csi](https://github.com/espressif/esp-csi) | Apache-2.0 |

### Tools (not shipped with the code)

| Tool | License |
|---|---|
| [uv](https://github.com/astral-sh/uv) | MIT OR Apache-2.0 |
