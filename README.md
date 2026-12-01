# wifi-sensing-BCM
wifi sensing project for best coding marathon


libki:
esp-csi
git clone https://github.com/espressif/esp-csi

## Python data analyzer

In VS Code, create a project virtual environment using **Python: Create Environment** and choose CPython (not the MSYS2 interpreter). Then install dependencies:

```powershell
.\.venv\Scripts\python.exe -m pip install -r requirements.txt
```

Run the analyzer with the serial port used by the ESP32:

```powershell
.\.venv\Scripts\python.exe analiza_danych.py --port COM3
```

Use `--baudrate` to change the serial speed (default: `115200`).

The same program is available as a package entry point, and a simulator runs it without hardware:

```powershell
.\.venv\Scripts\python.exe -m wifi_sensing monitor --port COM3
.\.venv\Scripts\python.exe -m wifi_sensing simulate               # demo bez sprzetu (okno wykresow)
.\.venv\Scripts\python.exe -m wifi_sensing simulate --no-gui --speed 10 --duration 100 --record demo
```

Ustawienia domyslne sa w `configs/default.toml`; wlasny plik z wybranymi kluczami podaje sie przez `--config`, a opcje z linii polecen nadpisuja oba pliki. Architektura: `docs/ARCHITEKTURA.md`.

### Zaleznosci

| Biblioteka | Do czego | Licencja |
| --- | --- | --- |
| [numpy](https://numpy.org) | obliczenia | BSD-3-Clause |
| [matplotlib](https://matplotlib.org) | wykresy | Matplotlib License (oparta na PSF, zgodna z BSD) |
| [pyserial](https://github.com/pyserial/pyserial) | port szeregowy | BSD-3-Clause |
| [tomli](https://github.com/hukkin/tomli) | odczyt TOML na Pythonie < 3.11 (od 3.11 `tomllib` z biblioteki standardowej) | MIT |
| [pytest](https://pytest.org) | testy (tylko `requirements-dev.txt`) | MIT |

### Wykrywanie obecnosci

Po starcie program kalibruje sie na pustym pokoju. Najpierw jest 10 s na wyjscie (`--calib-delay`), potem 30 s pomiaru (`--calib-seconds`). Nastepnie pokazuje stan: `PUSTO`, `OBECNOSC_RUCH` albo `OBECNOSC_BEZ_RUCHU`.

Klawisze w oknie wykresow:

- `k`: ponowna kalibracja
- `0`, `1`, `2`: etykieta prawdziwego stanu (pusto / ruch / bez ruchu)

Program zapisuje pliki w trzech folderach:

- `zdarzenia/`: zmiany stanu i alarmy
- `kalibracje/`: kalibracje. Mozna je wczytac ponownie przez `--load-calibration kalibracje/<plik>.json`
- `nagrania/`: nagrania (opisane nizej)

### Nagrywanie i ocena skutecznosci

Nagrywanie zapisuje kazda surowa linie z odbiornika (CSI, RSSI, logi), etykiety i znaczniki kalibracji do `nagrania/<nazwa>_<data>.tsv`. W trakcie nagrania wciskaj `0`/`1`/`2`, gdy zmienia sie prawdziwy stan pokoju.

```powershell
python analiza_danych.py --port COM3 --record wejscie_wyjscie --note "2 osoby, bez zaklocen"
```

Ocena odtwarza nagranie przez ten sam detektor. Liczy dokladnosc, czulosc i specyficznosc, falszywe alarmy (lacznie i na godzine), pominiete wejscia, opoznienia wykrycia oraz macierz pomylek:

```powershell
python ocena_nagrania.py "nagrania/*.tsv" --json wyniki.json --plot
python ocena_nagrania.py nagrania/x.tsv --margin 2 --window 2   # inne parametry na tych samych danych
```

Bez opcji nadpisujacych skrypt sprawdza tez, czy odtworzenie daje te same zmiany stanu co przebieg na zywo.
