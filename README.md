# wifi-sensing-BCM
wifi sensing project for best coding marathon


libki:
esp-csi
git clone https://github.com/espressif/esp-csi

## Wifi Sensing - analiza CSI (Rust)

Program czyta dane CSI z odbiornika ESP32, wykrywa obecnosc w pomieszczeniu, pokazuje wynik w panelu w przegladarce, steruje latarka telefonu i pozwala nagrywac oraz oceniac skutecznosc detektora. Ten sam kod dziala na zywo, na nagraniach i na symulatorze.

Backend jest napisany w Rust (wczesniej Python). Formaty nagran (`.tsv` v1), plikow kalibracji (JSON, wersja 3) i konfiguracji (TOML) sa bez zmian, wiec nagrania i kalibracje z wersji Python dzialaja dalej.

### Instalacja

Potrzebny jest Rust (kompilator `rustc` i `cargo`, wersja 1.77 lub nowsza).

macOS (Homebrew):

```bash
brew install rust
```

Linux / macOS (rustup, oficjalny instalator):

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

Windows: pobierz i uruchom `rustup-init.exe` z [rustup.rs](https://rustup.rs) (wymaga Visual Studio Build Tools z "Desktop development with C++").

Na Linuksie biblioteka portu szeregowego potrzebuje `libudev` i `pkg-config`: `sudo apt install libudev-dev pkg-config` (Ubuntu/Debian).

Kompilacja (z katalogu glownego repozytorium, pierwsza trwa 1-3 min):

```bash
cargo build --release
```

Program to jeden plik `target/release/wifi-sensing` (Windows: `target\release\wifi-sensing.exe`). Polecenia uruchamiaj z katalogu glownego repozytorium: stamtad czytany jest `configs/default.toml` i tam powstaja foldery `zdarzenia/`, `kalibracje/`, `nagrania/`. Zamiast `target/release/wifi-sensing ...` mozna pisac `cargo run --release -- ...`.

### Szybki start bez sprzetu

```bash
cargo run --release -- simulate
cargo run --release -- simulate --no-gui --speed 10 --duration 100 --record demo
```

Pierwsza komenda uruchamia symulator i otwiera panel w przegladarce (`http://localhost:8080`). Druga dziala bez panelu i bez czekania w czasie rzeczywistym: `--speed 10` przyspiesza symulacje 10 razy, `--duration 100` konczy po 100 s symulowanego czasu, a `--record demo` zapisuje nagranie do `nagrania/`.

### Praca z plytkami

Firmware nadajnika i odbiornika jest w `esp-idf/` (kompilacja i wgrywanie: `esp-idf/README.md`).

Odbiornik ESP32 podlacz kablem USB z transmisja danych i podaj jego port szeregowy:

```bash
wifi-sensing monitor --port COM3                    # Windows
wifi-sensing monitor --port /dev/ttyUSB0            # Linux
wifi-sensing monitor --port /dev/cu.usbserial-XXXX  # macOS (np. cu.usbserial-* albo cu.SLAB_USBtoUART)
```

(`wifi-sensing` = `target/release/wifi-sensing` albo `cargo run --release --`.)

Port mozna tez wpisac na stale jako `port` w sekcji `[serial]` pliku konfiguracji (patrz "Konfiguracja"). Gdy nie ma go ani tam, ani w `--port`, program wypisuje dostepne porty i konczy.

Predkosc portu to domyslnie 921600 bodow, tak jak w odbiorniku (`esp-idf/odbiornik/sdkconfig.defaults`). Zmiana po jednej stronie wymaga zmiany po drugiej (`--baudrate` albo `[serial] baudrate`). Pierwsze linie po starcie plytki (ROM ESP32 nadaje na 115200) pojawiaja sie w konsoli jako nieczytelne `[ESP32] ...`; to normalne.

Przebieg:

1. **Kalibracja.** Przez 10 s (`--calib-delay`) mozna wyjsc z pokoju, potem 30 s (`--calib-seconds`) program mierzy pusty pokoj. Na tej podstawie ustawiane sa progi.
2. **Detekcja.** Program pokazuje jeden z trzech stanow:
   - `PUSTO`
   - `OBECNOSC_RUCH`
   - `OBECNOSC_BEZ_RUCHU`

Gdy program nie nadaza czytac danych z odbiornika, konsola i panel pokazuja ostrzezenie `Program nie nadaza za odbiornikiem` (opoznienie wzgledem czasu ESP32 ponad 1 s). Stan i etykiety sa wtedy przesuniete w czasie wzgledem tego, co dzieje sie w pokoju.

Kalibracje zapisane przez wczesniejsze wersje programu (inna normalizacja i cechy) sa odrzucane z komunikatem: trzeba skalibrowac od nowa.

### Panel webowy

`monitor` i `simulate` domyslnie uruchamiaja panel w przegladarce (styl liquid glass): stan (PUSTO / RUCH / BEZ RUCHU) i postep kalibracji, wykres ruchu i odchylenia wzgledem progu, przewijany spektrogram CSI z ostatnich 30 s, telemetria (pakiety/s, RSSI, ramki, opoznienie odbioru) i log zdarzen. Frontend (`frontend/static/`, HTML/CSS/JS bez budowania) jest wbudowany w program w wersji `--release`.

Klawisze w panelu (sa tez przyciski):

- `k`: ponowna kalibracja
- `0`, `1`, `2`: etykieta prawdziwego stanu pokoju (pusto / ruch / bez ruchu)

Opcje panelu:

- `--http-port PORT`: port panelu (domyslnie 8080)
- `--http-host ADRES`: domyslnie `127.0.0.1`; `0.0.0.0` udostepnia panel w sieci lokalnej (np. na telefonie)
- `--no-browser`: nie otwieraj przegladarki automatycznie (panel dziala)
- `--no-gui`: bez panelu i bez latarki, tylko konsola; program konczy sie razem ze zrodlem danych
- `--torch-port PORT`: port strony latarki telefonu (domyslnie 8765)
- `--no-torch`: nie uruchamiaj latarki telefonu

Panel steruje tez latarka telefonu (patrz "Phone torch"): gdy detektor wykryje czlowieka (`OBECNOSC_RUCH` albo `OBECNOSC_BEZ_RUCHU`), latarka zapala sie od razu. Gdy nikogo nie ma (takze w czasie kalibracji), latarka gasnie po 10 s od ostatniej obecnosci, jesli nikt sie w tym czasie nie pojawi. Czas liczony jest z backendu, wiec w symulatorze z `--speed` skaluje sie razem z reszta.

Wyniki zapisywane sa w folderach:

- `zdarzenia/`: zmiany stanu i alarmy (JSON)
- `kalibracje/`: kalibracje (JSON). Mozna je wczytac ponownie opcja `--load-calibration kalibracje/<plik>.json`
- `nagrania/`: nagrania (patrz nizej)

### Przetwarzanie sygnalu

1. **Maska podnosnych** (`subcarrier_mask`): zostaja ramki o najczestszej dlugosci i podnosne niezerowe w ponad 90% pakietow kalibracji. Dwie pierwsze podnosne bufora sa zawsze pomijane (na ESP32 pierwsze 4 bajty CSI sa nieprawidlowe).
2. **Normalizacja AGC** (`agc_normalization`): amplitudy kazdego pola LTF (LLTF i HT-LTF, po 64 podnosne) sa dzielone przez srednia tego pola w danym pakiecie. Normalizacja calego pakietu naraz nie wystarcza: w nagraniach z ESP32 stosunek sredniej HT-LTF do LLTF przeskakuje z pakietu na pakiet miedzy ok. 1,9 a 0,95, a to zmienia ksztalt profilu jak ruch czlowieka.
3. **Cechy w oknie** (domyslnie 1 s pakietow):
   - ruch: odporne odchylenie w czasie (MAD) na kazdej podnosnej, srednio po podnosnych; pojedynczy znieksztalcony pakiet go nie podbija,
   - odchylenie od pustego pokoju: roznica sredniego profilu w oknie i profilu z kalibracji, w jednostkach odchylenia z kalibracji.
4. **Progi**: percentyl cech z kalibracji (`percentile`, domyslnie 99) razy margines (`margin`, domyslnie 1,5). Ruch ponad progiem daje `OBECNOSC_RUCH`, w przeciwnym razie odchylenie ponad progiem sugeruje `OBECNOSC_BEZ_RUCHU`.
5. **Potwierdzanie obecnosci**: przy wyjsciu ze stanu `PUSTO` wyniki ruchu i bezruchu licza sie wspolnie do `confirmations` (domyslnie 3). Naprzemienne rozpoznawanie ruchu i bezruchu nie blokuje juz wejscia w obecnosc. Zmiana podtypu aktywnosci i powrot do `PUSTO` nadal wymagaja kolejnych zgodnych ocen.
6. **Ochrona przed pojedynczym zakloceniem**: wejscie z `PUSTO` w obecnosc statyczna wymaga dodatkowo odchylenia medianowego profilu okna ponad prog. Pojedynczy pakiet o zmienionym ksztalcie nie wystarcza do potwierdzenia obecnosci. Po potwierdzeniu obecnosci ten dodatkowy warunek nie jest stosowany, zeby nie gubic osoby podczas przejscia ruch/bezruch.
7. **Przerwy w danych**: po przerwie dluzszej niz dwukrotny czas okna wynikajacy z kalibracji albo cofnieciu czasu ramki detektor odrzuca stare okno i oczekujace potwierdzenia. Identyczny znacznik czasu oraz ramki z niepoprawnymi amplitudami sa pomijane. Nowa decyzja wymaga zebrania swiezych probek; ostatni potwierdzony stan pozostaje do tego czasu bez zmian.

Te zabezpieczenia nie sa osobnym monitorem utraty polaczenia: podczas calkowitej ciszy detektor nie otrzymuje ramek i nie moze sam oglosic braku aktualnych danych. Profil pustego pokoju nie jest automatycznie adaptowany, aby nie nauczyc sie nieruchomej osoby jako tla. Po zmianie ustawienia plytek lub otoczenia nalezy ponownie skalibrowac pusty pokoj. Skutecznosc FP/FN wymaga pomiarow na rzeczywistych, oznaczonych nagraniach.

Obliczenia (sumy, mediana, percentyl, odchylenie) odtwarzaja numpy z wersji Python, wiec nagrania wzorcowe daja te same progi i decyzje.

### Nagrywanie i etykiety

`--record NAZWA` zapisuje kazda surowa linie z odbiornika (CSI, RSSI, logi), etykiety i znaczniki kalibracji do `nagrania/NAZWA_<data>.tsv`. Bez nazwy plik nazywa sie `nagranie_<data>.tsv`.

```bash
wifi-sensing monitor --port COM3 --record wejscie_wyjscie --note "2 osoby, bez zaklocen"
```

- `--note TEKST`: opis scenariusza zapisywany w nagraniu
- `--label STAN`: poczatkowa etykieta prawdziwego stanu (`PUSTO`, `OBECNOSC_RUCH`, `OBECNOSC_BEZ_RUCHU`)
- klawisze `0`, `1`, `2` w panelu w czasie nagrywania: zmiana etykiety, gdy zmienia sie prawdziwy stan pokoju

Etykiety sa potrzebne do oceny: bez nich nie ma z czym porownac decyzji detektora.

### Ocena skutecznosci

```bash
wifi-sensing evaluate "nagrania/*.tsv" --json wyniki.json --plot
wifi-sensing evaluate nagrania/x.tsv --margin 2 --window 2
wifi-sensing evaluate nagrania/x.tsv --calib-recording nagrania/pusty.tsv
```

Najwazniejsze opcje:

- `--calibration PLIK.json`: uzyj tej kalibracji zamiast kalibracji z nagrania
- `--calib-recording PLIK.tsv`: skalibruj na calym innym nagraniu pustego pokoju
- `--window`, `--margin`, `--confirmations`, `--percentile`: nadpisz parametry detektora obecnosci
- `--tolerance S`: ile sekund po zmianie etykiety nie oceniac (domyslnie 3 s)
- `--json PLIK`: zapisz wyniki do JSON
- `--plot` / `--plot-dir FOLDER`: zapisz wykres `<nagranie>_ocena.svg` (otwiera sie w przegladarce)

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

```bash
wifi-sensing experiment "nagrania/*.tsv" --grid detectors.presence.margin=1.5,2,3 --grid detectors.presence.window_s=1,2 --out-md wyniki.md --out-csv wyniki.csv --json wyniki.json
```

- `--grid KLUCZ=W1,W2,...`: klucz konfiguracji i wartosci do sprawdzenia. Opcje mozna powtarzac, a program sprawdza wszystkie kombinacje.
- `--calibration` / `--calib-recording` / `--tolerance`: jak w `evaluate`
- `--out-md`, `--out-csv`, `--json`: zapis tabeli (Markdown, CSV) i pelnych wynikow

Tabele w Markdown mozna wkleic do README jako wyniki eksperymentu.

### Konfiguracja

Ustawienia domyslne sa w `configs/default.toml`. Wlasny plik z wybranymi kluczami podaje sie opcja `--config`:

```bash
wifi-sensing monitor --port COM3 --config moja_konfiguracja.toml
```

Kolejnosc (kazda kolejna warstwa nadpisuje poprzednia):

1. wartosci domyslne w `crates/wifi-sensing/src/config.rs`
2. `configs/default.toml`
3. plik podany przez `--config` (moze zawierac tylko czesc kluczy)
4. opcje z linii polecen

Pelna lista opcji: `wifi-sensing <polecenie> --help`.

### Testy

```bash
cargo test --workspace
```

Nagrania wzorcowe w `tests/data/` (syntetyczne, wygenerowane wersja Python) sluza do testow regresji: odtworzenie musi dac dokladnie te same zmiany stanu, progi i metryki co w `*.expected.json`. Nie zmieniaj ich, chyba ze zespol zdecyduje, ze zachowanie detektora ma sie zmienic.

### Struktura kodu

Szczegolowy opis architektury: `docs/ARCHITEKTURA.md`.

- `Cargo.toml`: workspace
- `crates/wifi-sensing/`: biblioteka (potok, filtry, detektory, formaty, konfiguracja, zrodla, symulator, monitor)
- `crates/wifi-eval/`: ocena i eksperymenty (`evaluate`, `experiment`)
- `crates/wifi-panel/`: panel webowy (HTTP + SSE), most potok -> przegladarka, latarka telefonu
- `crates/wifi-cli/`: program `wifi-sensing` (linia polecen)
- `frontend/static/`: panel (HTML/CSS/JS)
- `torch.html`: strona latarki dla telefonu
- `configs/default.toml`: domyslna konfiguracja
- `tests/data/`: nagrania wzorcowe i oczekiwane wyniki
- `esp-idf/`: firmware ESP32 (ESP-IDF) nadajnika i odbiornika, opis w `esp-idf/README.md`
- `kosz/`: nieuzywane pliki

## Demo visualiser

A window whose background is white when someone is present (`anybody_here = True`) and black otherwise (standalone Python + tkinter demo, not connected to the detector):

```bash
python demo_visualiser/app.py
```

## Phone torch (demo alarm light)

An Android phone's torch follows the presence detector. The phone runs a web page (`torch.html`) in Chrome, connected to the laptop over USB.

1. On the phone, enable **Developer options → USB debugging** and plug it into the laptop.
2. Install `adb` from [Android SDK Platform-Tools](https://developer.android.com/tools/releases/platform-tools) (a tool used for setup; not a code dependency).
3. Forward the port over USB (repeat after every replug):
   ```
   adb reverse tcp:8765 tcp:8765
   ```
4. Start the app: `wifi-sensing simulate` or `wifi-sensing monitor --port ...` (the torch server starts with the panel), or the torch alone for testing: `wifi-sensing torch` (**Space** toggles the torch, **q** quits).
5. In Chrome on the phone open `http://localhost:8765`, tap **Start** and allow camera access. The screen also turns red while the torch is on.

Use `localhost` through `adb reverse`, not the laptop's IP address: Chrome only allows camera (and therefore torch) access on secure origins, and `localhost` counts as one.

## Dependencies and licenses

### Rust crates (direct dependencies, see `Cargo.toml`)

| Crate | Used for | License |
|---|---|---|
| [serde](https://github.com/serde-rs/serde), [serde_json](https://github.com/serde-rs/json) | JSON (recordings metadata, calibrations, results, panel messages) | MIT OR Apache-2.0 |
| [toml](https://github.com/toml-rs/toml) | configuration files | MIT OR Apache-2.0 |
| [chrono](https://github.com/chronotope/chrono) | local time stamps in file names | MIT OR Apache-2.0 |
| [rand](https://github.com/rust-random/rand), rand_distr, rand_pcg | simulator | MIT OR Apache-2.0 |
| [serialport](https://github.com/serialport/serialport-rs) | ESP32 receiver serial port | MPL-2.0 |
| [glob](https://github.com/rust-lang/glob) | `nagrania/*.tsv` patterns | MIT OR Apache-2.0 |
| [axum](https://github.com/tokio-rs/axum), [tokio](https://github.com/tokio-rs/tokio), [futures-util](https://github.com/rust-lang/futures-rs) | panel and torch HTTP/SSE servers | MIT (futures-util: MIT OR Apache-2.0) |
| [rust-embed](https://github.com/pyrossh/rust-embed) | frontend files built into the binary | MIT |
| [base64](https://github.com/marshallpierce/rust-base64) | spectrogram data in panel messages | MIT OR Apache-2.0 |
| [open](https://github.com/Byron/open-rs) | opening the browser | MIT |
| [clap](https://github.com/clap-rs/clap) | command line | MIT OR Apache-2.0 |
| [ctrlc](https://github.com/Detegr/rust-ctrlc) | Ctrl+C handling | MIT OR Apache-2.0 |
| [crossterm](https://github.com/crossterm-rs/crossterm) | key presses in `wifi-sensing torch` | MIT |
| [tower](https://github.com/tower-rs/tower), http-body-util, [tempfile](https://github.com/Stebalien/tempfile) | tests only | MIT (tempfile: MIT OR Apache-2.0) |

Transitive dependencies are listed by `cargo tree`.

### Demo visualiser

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
| [Rust toolchain](https://www.rust-lang.org/) (`rustc`, `cargo`, `rustup`) | MIT OR Apache-2.0 |
| [adb](https://developer.android.com/tools/releases/platform-tools) | Apache-2.0 |
