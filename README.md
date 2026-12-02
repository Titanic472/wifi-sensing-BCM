# WiFi Sensing BCM: czujnik obecności w pomieszczeniu na CSI z ESP32

Czujnik, który **bez kamer i bez noszonych urządzeń** wykrywa, że w chronionym pomieszczeniu pojawił się człowiek. Dwie płytki ESP32 wymieniają pakiety Wi-Fi, odbiornik mierzy z nich CSI (Channel State Information), a program na komputerze porównuje je z profilem pustego pokoju. Ciało człowieka na drodze sygnału zmienia CSI, więc obecność da się wykryć także wtedy, gdy ktoś stoi nieruchomo.

Projekt na hackathon **WiFi Sensing** (temat: *security / intrusion*). Nazwa repozytorium: BCM, czyli *best coding marathon*.

## Spis treści

1. [Projekt w skrócie](#1-projekt-w-skrócie)
2. [Jak to działa](#2-jak-to-działa)
3. [Instalacja i uruchomienie](#3-instalacja-i-uruchomienie)
4. [Wyniki i odporność na zakłócenia](#4-wyniki-i-odporność-na-zakłócenia)
5. [R&D: wybory, odrzucone alternatywy, nieudane eksperymenty](#5-rd-wybory-odrzucone-alternatywy-nieudane-eksperymenty)
6. [Praca z AI](#6-praca-z-ai)
7. [Licencje i zależności](#7-licencje-i-zależności)
8. [Struktura repozytorium i testy](#8-struktura-repozytorium-i-testy)
9. [Fair play](#9-fair-play)

---

## 1. Projekt w skrócie

### Problem i pomysł

Klasyczny czujnik ruchu (PIR) nie widzi intruza, który znieruchomiał, a kamera narusza prywatność i wymaga światła. Wi-Fi przenika ściany i nie potrzebuje światła, więc zmiany w sygnale odbitym od człowieka można wykorzystać do ochrony przestrzeni.

Program rozróżnia trzy stany pomieszczenia:

| Stan | Znaczenie |
| --- | --- |
| `PUSTO` | CSI zgadza się z profilem pustego pokoju |
| `OBECNOSC_RUCH` | w oknie analizy widać ruch (odporne odchylenie w czasie ponad progiem) |
| `OBECNOSC_BEZ_RUCHU` | brak ruchu, ale profil CSI odbiega od pustego pokoju (np. osoba stoi nieruchomo na linii płytek) |

Po wykryciu człowieka system zapala **alarm świetlny**: latarkę telefonu z Androidem sterowaną przez przeglądarkę (patrz [Alarm: latarka telefonu](#alarm-latarka-telefonu)).

### Co nas wyróżnia

- **Trzy stany zamiast „jest ruch / nie ma ruchu”.** Osobny stan dla osoby nieruchomej jest istotny dla ochrony, bo intruz może się zatrzymać.
- **Własny firmware na ESP-IDF 5.x** (ESP-NOW, HT20, stały MAC i znacznik w pakiecie), a nie gotowy przykład. Odbiornik przyjmuje wyłącznie nasze pakiety, więc obcy ruch w eterze nie trafia do analizy.
- **Normalizacja AGC osobno dla każdego pola LTF.** Sprzętowe AGC ESP32 zmienia skalę amplitud niezależnie od ruchu, a klasyczne ESP32 nie pozwala zablokować wzmocnienia. Opis w [2.4](#24-agc-najważniejsza-pułapka-sprzętowa).
- **Powtarzalna ocena.** Każdą liczbę w README da się odtworzyć: ten sam kod działa na żywo, na nagraniu i na symulatorze, a czas pochodzi wyłącznie z ramek, więc odtworzenie nagrania jest deterministyczne. Polecenia `evaluate` i `experiment` liczą dokładność, fałszywe alarmy i opóźnienia na nagraniach z etykietami.
- **Panel na żywo** w przeglądarce: stan, wykres ruchu względem progu, spektrogram CSI z ostatnich 30 s, telemetria łącza i log zdarzeń.
- **Jeden plik wykonywalny** (`wifi-sensing`) z wbudowanym panelem; backend w Rust.

### Zgodność z regulaminem

| Warunek dopuszczenia (pkt 2 zasad) | Stan |
| --- | --- |
| Temat: security / intrusion | Wykrywanie obecności i wejścia człowieka do chronionego pomieszczenia |
| CSI z ESP32 | Odbiornik ESP32 (klasyczny, DevKitC) wypisuje CSI na port szeregowy |
| Kod w publicznym repozytorium GitHub | Tak (to repozytorium) |
| Kod powstał w trakcie hackathonu | Historia commitów zaczyna się 2026-12-01 09:50. Zewnętrzny kod wchodzi wyłącznie jako zależności (sekcja [7](#7-licencje-i-zależności)) |

---

## 2. Jak to działa

### 2.1 Układ sprzętowy

```text
 ┌────────────┐   ESP-NOW, HT20 MCS0, 10 pakietów/s   ┌────────────┐  USB (921600 bodów)  ┌─────────────┐
 │ ESP32      │ ─────────────────────────────────────►│ ESP32      │ ────────────────────►│ komputer    │
 │ NADAJNIK   │     kanał 2,4 GHz, człowiek na drodze │ ODBIORNIK  │   linie CSI / RSSI   │ wifi-sensing│
 └────────────┘     sygnału zmienia CSI               └────────────┘                      └──────┬──────┘
   (powerbank)                                                                                   │ panel (HTTP + SSE)
                                                                                                 ▼
                                                                          przeglądarka  +  telefon (latarka)
```

- 2 płytki ESP32-DevKitC, kable micro-USB z liniami danych, komputer z macOS, Linuksem lub Windows.
- Płytki nie mogą się poruszać w trakcie pomiarów: nawet niewielka zmiana położenia zmienia CSI.
- W testach sprawdzaliśmy m.in. osobę stojącą nieruchomo **na linii między płytkami** i poza nią.

### 2.2 Firmware (`esp-idf/`)

Napisany od zera na ESP-IDF 5.x (nie korzystamy z kodu ESP32-CSI-Tool; powód w [sekcji 5](#5-rd-wybory-odrzucone-alternatywy-nieudane-eksperymenty)). Szczegóły kompilacji: [esp-idf/README.md](esp-idf/README.md).

**Nadajnik** (`esp-idf/nadajnik/`):
- wysyła broadcastem pakiety ESP-NOW w stałym tempie `CSI_SEND_HZ` = 10 pakietów/s, z wymuszoną modulacją HT20 MCS0 (domyślnie ESP-NOW nadaje 1 Mb/s w 802.11b i odbiornik nie dostaje wtedy CSI z HT-LTF),
- ma stały, ustawiany programowo MAC, więc po wymianie płytki nic nie trzeba przepisywać,
- w treści pakietu niesie znacznik `CSI1` i numer kolejny (pozwala odróżnić nasze pakiety od cudzych i policzyć zgubione),
- nadaje ze stałą mocą (15 dBm), żeby skala sygnału w odbiorniku była stała.

**Odbiornik** (`esp-idf/odbiornik/`):
- przyjmuje tylko ramki z MAC nadajnika, ze znacznikiem w treści, w HT20, odebrane bez błędu, więc wszystkie mają tę samą długość i układ podnośnych,
- callback Wi-Fi tylko kopiuje dane do kolejki, a osobne zadanie wypisuje linie na port szeregowy (`printf` w callbacku blokował stos Wi-Fi i gubił pakiety),
- wypisuje `CSI,<ms>,v1,...,v256` (int8: pole LLTF i HT-LTF po 64 podnośne, pary im/re), `RSSI,<ms>,<dBm>` i co 2 s linię `STAT` (liczba ramek ogółem i od nadajnika, odrzucone, zgubione, pełna kolejka, zakres RSSI),
- zeruje pierwsze 4 bajty bufora CSI, które na ESP32 są nieprawidłowe (`first_word_invalid`),
- pracuje z prędkością portu 921600 bodów.

Wspólne ustawienia (kanał Wi-Fi, tempo, MAC nadajnika, format pakietu) są w [esp-idf/wspolne.h](esp-idf/wspolne.h). Kanał wybieramy jako najmniej obciążony w pomieszczeniu, korzystając z analizy logów z narzędzia „Diagnostyka sieci bezprzewodowej” (patrz [sekcja 6](#6-praca-z-ai)); aktualna wartość w pliku to 6.

### 2.3 Przetwarzanie na komputerze (`crates/`)

```text
 źródło: port szeregowy │ nagranie (.tsv) │ symulator
   └─► parser linii CSI (amplituda = sqrt(im² + re²))
        └─► filtry:  maska podnośnych ─► normalizacja AGC (osobno w każdym polu LTF)
             └─► detektor obecności ─► zdarzenia ─► konsola │ pliki JSON │ alarm │ panel │ latarka │ ocena
```

1. **Maska podnośnych** (`subcarrier_mask`): zostają ramki o najczęstszej długości i podnośne niezerowe w ponad 90% pakietów kalibracji. Dwie pierwsze podnośne bufora są zawsze pomijane.
2. **Normalizacja AGC** (`agc_normalization`): amplitudy każdego pola LTF są dzielone przez średnią tego pola w danym pakiecie.
3. **Kalibracja pustego pokoju**: 10 s na wyjście z pokoju, potem 30 s pomiaru. Z kalibracji powstają profil średni, odchylenie na każdej podnośnej i progi.
4. **Cechy na oknie ok. 1 s pakietów:**
   - *ruch*: odporne odchylenie w czasie (MAD × 1,4826) na każdej podnośnej, uśrednione po podnośnych,
   - *odchylenie od pustego pokoju*: różnica średniego profilu w oknie i profilu z kalibracji, w jednostkach odchylenia z kalibracji.
5. **Decyzja:** ruch ponad progiem to `OBECNOSC_RUCH`, w przeciwnym razie odchylenie ponad progiem to `OBECNOSC_BEZ_RUCHU`, w przeciwnym razie `PUSTO`. Progi to 99. percentyl cech z kalibracji razy margines 1,5. Zmiana stanu wymaga 3 zgodnych ocen z rzędu (histereza).

Parametry (okno, margines, percentyl, liczba potwierdzeń) są w [configs/default.toml](configs/default.toml). Pełny opis architektury: [docs/ARCHITEKTURA.md](docs/ARCHITEKTURA.md).

### 2.4 AGC: najważniejsza pułapka sprzętowa

ESP32 ma sprzętowe **automatyczne sterowanie wzmocnieniem (AGC)**. Dopasowuje ono wzmocnienie odbiornika do poziomu sygnału, więc skala amplitud CSI zmienia się między pakietami, **niezależnie od tego, czy ktoś się rusza**. Na prawdziwych nagraniach stosunek średniej amplitudy HT-LTF do LLTF przeskakiwał z pakietu na pakiet między ok. 1,9 a 0,95. Taki skok wygląda dla detektora dokładnie jak ruch człowieka.

Co z tym robimy:
- **Blokada AGC** (komponent Espressifu `esp_csi_gain_ctrl`) działa tylko na ESP32-S3/C3/C5/C6/C61. **Klasyczne ESP32 (nasze płytki) jej nie obsługuje**: dla tego układu komponent ma pustą bibliotekę. Kod odbiornika ma blokadę włączoną warunkowo (`FORCE_GAIN`), więc na nowszych układach wystarczy zmienić target.
- Na klasycznym ESP32 skalę wyrównuje program: filtr `agc_normalization` dzieli każde pole LTF przez jego średnią. Normalizacja całego pakietu naraz nie wystarcza, bo pola LLTF i HT-LTF mają różne, niezależnie skaczące skale.
- Linia `STAT` pokazuje zakres RSSI, żeby było widać, jak bardzo skacze poziom sygnału.

Ta pułapka kosztowała nas dużo czasu. Opis tego, jak do niej doszło i dlaczego AI jej nie przewidziało, jest w [sekcji 6](#6-praca-z-ai).

### 2.5 Panel webowy

`monitor` i `simulate` uruchamiają panel w przeglądarce (`http://localhost:8080`): stan i postęp kalibracji, wykres ruchu i odchylenia względem progu, przewijany spektrogram CSI z ostatnich 30 s, telemetria (pakiety/s, RSSI, liczba ramek, opóźnienie odbioru) i log zdarzeń. Frontend to czysty HTML/CSS/JS bez budowania i bez zewnętrznych bibliotek (wykresy rysowane na `canvas` własnym kodem), wbudowany w program w wersji `--release`. Dane płyną do przeglądarki przez Server-Sent Events (`/stream`), a komendy wracają przez `POST /api/key`.

Klawisze w panelu (są też przyciski): `k` – ponowna kalibracja, `0` / `1` / `2` – etykieta prawdziwego stanu pokoju (pusto / ruch / bez ruchu), potrzebna do nagrań i oceny.

### Alarm: latarka telefonu

Telefon z Androidem otwiera w Chrome stronę [torch.html](torch.html) serwowaną przez program. Gdy detektor wykryje człowieka (`OBECNOSC_RUCH` albo `OBECNOSC_BEZ_RUCHU`), latarka zapala się od razu, a ekran robi się czerwony. Latarka gaśnie po 10 s od ostatniej obecności.

1. Na telefonie włącz **Opcje programisty → Debugowanie USB** i podłącz go do komputera.
2. Zainstaluj `adb` ([Android SDK Platform-Tools](https://developer.android.com/tools/releases/platform-tools); narzędzie pomocnicze, nie zależność kodu).
3. Przekieruj port (po każdym podłączeniu telefonu): `adb reverse tcp:8765 tcp:8765`
4. Uruchom `wifi-sensing monitor ...` (albo `wifi-sensing torch`, żeby przetestować samą latarkę: spacja przełącza, `q` kończy).
5. W Chrome na telefonie otwórz `http://localhost:8765`, dotknij **Start** i zezwól na aparat.

Używamy `localhost` przez `adb reverse`, a nie adresu IP komputera, bo Chrome pozwala użyć aparatu (a więc latarki) tylko na bezpiecznych originach, a `localhost` takim jest.

---

## 3. Instalacja i uruchomienie

### Wymagania

| Element | Wymaganie |
| --- | --- |
| Rust | aktualna stabilna wersja (`rustc` + `cargo`); testowane na 1.100.1 |
| Linux | do portu szeregowego: `sudo apt install libudev-dev pkg-config` |
| Windows | Visual Studio Build Tools z „Desktop development with C++” |
| Firmware | ESP-IDF 5.x (zalecane 5.4 lub nowsze), płytki ESP32 |
| Przeglądarka | Chrome (panel i latarka) |

ESP-IDF v4.3 z instrukcji organizatorów **nie wystarczy**: brakuje w nim pól `payload` / `payload_len` w `wifi_csi_info_t`, z których korzysta odbiornik.

### Kompilacja programu

```bash
cargo build --release
```

Powstaje jeden plik `target/release/wifi-sensing` (Windows: `target\release\wifi-sensing.exe`). Polecenia uruchamiaj z katalogu głównego repozytorium: stamtąd czytany jest `configs/default.toml` i tam powstają foldery `zdarzenia/`, `kalibracje/` i `nagrania/`. Zamiast `target/release/wifi-sensing ...` można pisać `cargo run --release -- ...`.

### Szybki start bez sprzętu (symulator)

```bash
cargo run --release -- simulate
cargo run --release -- simulate --no-gui --speed 10 --duration 100 --record demo
```

Pierwsze polecenie uruchamia symulator i otwiera panel. Drugie działa bez panelu i bez czekania w czasie rzeczywistym (`--speed 10` to 10 razy szybciej), a `--record demo` zapisuje nagranie do `nagrania/`.

### Wgranie firmware'u

Po aktywacji środowiska ESP-IDF (`export.sh` albo `export.ps1`):

```bash
cd esp-idf/nadajnik
idf.py set-target esp32
idf.py -p <PORT_NADAJNIKA> flash monitor

cd ../odbiornik
idf.py set-target esp32          # pobiera komponent espressif/esp_csi_gain_ctrl
idf.py -p <PORT_ODBIORNIKA> flash
idf.py -p <PORT_ODBIORNIKA> monitor --monitor-baud 921600
```

Jeśli odbiornik był już budowany, przed kompilacją usuń `esp-idf/odbiornik/sdkconfig` (plik `sdkconfig.defaults` działa tylko przy tworzeniu nowego `sdkconfig`). Kanał, tempo i MAC zmienia się w `esp-idf/wspolne.h` (wspólne dla obu płytek). Po wgraniu linia `STAT` w monitorze ma być czytelna przy 921600 bodów.

### Praca z płytkami

Odbiornik podłącz kablem USB z transmisją danych i podaj jego port szeregowy:

```bash
wifi-sensing monitor --port COM3                    # Windows
wifi-sensing monitor --port /dev/ttyUSB0            # Linux
wifi-sensing monitor --port /dev/cu.usbserial-XXXX  # macOS (np. cu.SLAB_USBtoUART)
```

Bez `--port` program wypisuje dostępne porty i kończy. Port można też wpisać na stałe w `configs/default.toml` (`[serial] port`). Prędkość portu (921600) musi się zgadzać po obu stronach (`--baudrate` albo `[serial] baudrate`).

Przebieg:

1. **Kalibracja.** Przez 10 s (`--calib-delay`) wychodzisz z pokoju, potem 30 s (`--calib-seconds`) program mierzy pusty pokój. Zapisaną kalibrację można wczytać opcją `--load-calibration kalibracje/<plik>.json`.
2. **Detekcja.** Program pokazuje jeden z trzech stanów. Ponowną kalibrację uruchamia klawisz `k`.

Gdy program nie nadąża czytać portu, konsola i panel pokazują ostrzeżenie `Program nie nadaza za odbiornikiem` (opóźnienie względem czasu ESP32 ponad 1 s), bo wtedy stany i etykiety są przesunięte względem tego, co dzieje się w pokoju.

### Nagrywanie i etykiety

```bash
wifi-sensing monitor --port COM3 --record wejscie_wyjscie --note "2 osoby, bez zaklocen"
```

`--record NAZWA` zapisuje każdą surową linię z odbiornika (CSI, RSSI, logi), etykiety i znaczniki kalibracji do `nagrania/NAZWA_<data>.tsv`. `--note` opisuje scenariusz (np. `"zaklocenia: 2 dodatkowe ESP32"`), `--label` ustawia etykietę początkową, a klawisze `0`, `1`, `2` w panelu zmieniają etykietę, gdy zmienia się prawdziwy stan pokoju. Bez etykiet nie ma z czym porównać decyzji detektora.

### Ocena skuteczności i eksperymenty

```bash
wifi-sensing evaluate "nagrania/*.tsv" --json wyniki.json --plot
wifi-sensing evaluate nagrania/x.tsv --calib-recording nagrania/pusty.tsv --margin 2 --window 2
wifi-sensing experiment "nagrania/*.tsv" \
    --grid detectors.presence.margin=1.5,2,3 --grid detectors.presence.window_s=1,2 \
    --out-md wyniki.md --out-csv wyniki.csv
```

Metryki: dokładność 3 klas i obecności tak/nie, czułość, specyficzność, fałszywe alarmy (łącznie i na godzinę pustego pokoju), pominięte wejścia, opóźnienie wykrycia (mediana, maksimum) i macierz pomyłek. Po każdej zmianie etykiety pomijane jest 3 s (`--tolerance`). Gdy parametry nie są nadpisane, raport sprawdza też zgodność odtworzenia z przebiegiem na żywo (`Zgodnosc z przebiegiem na zywo: TAK/NIE`).

### Konfiguracja

Ustawienia domyślne: `configs/default.toml`. Własny plik z wybranymi kluczami podaje się opcją `--config`. Kolejność (każda warstwa nadpisuje poprzednią): wartości w kodzie, `configs/default.toml`, plik z `--config`, opcje z linii poleceń. Pełna lista opcji: `wifi-sensing <polecenie> --help`.

### Scenariusz demo

1. Uruchom `wifi-sensing monitor --port <PORT> --record demo --note "demo"`, wyjdź z pokoju na czas kalibracji (10 s + 30 s).
2. Wejdź, idź (`OBECNOSC_RUCH`), zatrzymaj się na linii płytek (`OBECNOSC_BEZ_RUCHU`), wyjdź (`PUSTO`). Latarka telefonu zapala się i gaśnie razem ze stanem.
3. Powtórz scenariusz po włączeniu przez jury dodatkowych płytek ESP32 na naszym kanale.

---

## 4. Wyniki i odporność na zakłócenia

### 4.1 Metodyka

Etykiety (prawdziwy stan pokoju) wpisuje człowiek klawiszami `0`/`1`/`2` w czasie nagrania. Ocena odtwarza nagranie tym samym kodem co na żywo i porównuje decyzję detektora z etykietą po każdej ramce CSI (ok. 10 razy na sekundę). Po każdej zmianie etykiety 3 s nie jest oceniane (człowiek potrzebuje czasu na wejście i wyjście).

### 4.2 Test regresji na nagraniach syntetycznych

> Uwaga: to **nie jest** wynik na prawdziwym pokoju. Nagrania w `tests/data/` są **syntetyczne** (wygenerowane symulatorem w wersji Python, której generatora nie ma już w repozytorium). Chronią przed przypadkową zmianą zachowania detektora, ale nie dowodzą, że działa on w realnym pomieszczeniu. Symulator losuje wzmocnienie jako jeden mnożnik na pakiet (0,85–1,15), więc nie odtwarza skoków skali między polami LTF z prawdziwych płytek.

Wynik `wifi-sensing evaluate tests/data/*.tsv` (2026-12-02, parametry domyślne: okno 1 s, margines 1,5, percentyl 99, 3 potwierdzenia):

| Nagranie | Oceniony czas | Dokładność 3 klas | Czułość | Specyficzność | Fałszywe alarmy | Wejścia wykryte (mediana opóźnienia) | Wyjścia wygaszone (mediana) |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `empty` | 62 s | 100% | brak wejść | 100% | 0 | 0/0 | 0/0 |
| `enter_exit` | 52 s | 100% | 100% | 100% | 0 | 1/1 (0,4 s) | 1/1 (1,0 s) |
| `recalibration` | 42 s | 100% | 100% | 100% | 0 | 2/2 (0,4 s) | 2/2 (1,0 s) |
| **Razem** | **156 s (1573 próbki)** | **100%** | **100%** | **100%** | **0** | **3/3 (0,4 s)** | **3/3 (1,0 s)** |

### 4.3 Wyniki w prawdziwym pomieszczeniu

Jedyny zapisany pomiar na prawdziwych płytkach pochodzi z pierwszych nagrań po poprawce AGC (commit `0a351a8`; okno 10 pakietów, kalibracja na pustym pokoju): **osoba stojąca na linii płytek dawała stan obecności w ok. 40% próbek** (przed poprawką prawie nigdy), a **pusty pokój w 0% próbek**. To wczesny, mały pomiar; nagrania nie są częścią repozytorium (katalog `nagrania/` jest tworzony lokalnie).

> **Do uzupełnienia przez zespół** po końcowych nagraniach z sali (polecenie: `wifi-sensing evaluate "nagrania/*.tsv" --json wyniki.json`):
>
> | Scenariusz | Dokładność | Czułość | Specyficzność | Fałszywe alarmy / h | Opóźnienie wykrycia |
> | --- | --- | --- | --- | --- | --- |
> | Pusty pokój, bez zakłóceń | … | … | … | … | … |
> | Wejście, ruch, stanie, wyjście | … | … | … | … | … |
> | Z dodatkowymi płytkami ESP32 na naszym kanale | … | … | … | … | … |

### 4.4 Odporność na zakłócenia

| Zakłócenie | Mechanizm w projekcie | Stan weryfikacji |
| --- | --- | --- |
| Obcy ruch sieciowy na kanale, inne płytki ESP32 | Odbiornik przyjmuje tylko ramki z MAC nadajnika, ze znacznikiem `CSI1`, w HT20 i bez błędów, więc obce ramki nie trafiają do analizy (filtr nie usuwa fizycznych skutków obcego ruchu, np. kolizji). Linia `STAT` porównuje liczbę ramek ogółem z liczbą od nadajnika (duża różnica = dużo obcego ruchu). Niskie tempo (10 pakietów/s) | Mechanizm zaimplementowany; pomiar z dodatkowymi płytkami: do uzupełnienia (4.3) |
| Skoki wzmocnienia (AGC) | Normalizacja każdego pola LTF osobno | Zmierzone na prawdziwych nagraniach ([2.4](#24-agc-najważniejsza-pułapka-sprzętowa), [sekcja 5](#5-rd-wybory-odrzucone-alternatywy-nieudane-eksperymenty)) |
| Pojedyncze zniekształcone pakiety | Cecha ruchu jako MAD (mediana), a nie odchylenie standardowe; odrzucanie ramek o innej długości | Testy jednostkowe |
| Gubienie pakietów, zator na porcie szeregowym | Kolejka i osobne zadanie wypisujące, 921600 bodów, liczniki `zgubione` / `kolejka_pelna` w `STAT`, kontrola opóźnienia odbioru po stronie komputera (`serial_lag`) | Pierwsze nagrania z płytek miały do 44 s opóźnienia; opóźnienie jest teraz mierzone (`max_lag_s` w raporcie `evaluate`), wpływ końcowy do potwierdzenia na nagraniach z sali |
| Wolny dryf otoczenia (temperatura, meble, drzwi) | Ręczna ponowna kalibracja (`k`) | Ograniczenie: profil nie adaptuje się sam |
| Oszukanie czujnika (spoofing nadajnika) | Filtr MAC + znacznik + numer kolejny w pakiecie (nie zabezpiecza przed świadomym atakiem; brak szyfrowania) | Nie testowane; pomysł rozbudowy w [docs/ARCHITEKTURA.md](docs/ARCHITEKTURA.md) |

### 4.5 Znane ograniczenia

- Profil pustego pokoju nie adaptuje się w czasie; po zmianie otoczenia trzeba skalibrować ponownie.
- Progi liczone są na tych samych danych, z których powstał profil, więc mogą być zaniżone.
- Linia CSI z nieparzystą liczbą wartości traci po cichu ostatnią wartość, a obcięte linie trafiają do filtra maski (ten je odrzuca przez sprawdzenie długości).
- Długość okna w pakietach wynika z tempa zmierzonego w kalibracji według czasu komputera; gdy program nie nadąża, okno wychodzi za krótkie.
- Przejście `OBECNOSC_BEZ_RUCHU` → `PUSTO` było sprawdzone na symulatorze, a nie na prawdziwych danych.
- Pliki w `tests/data/` są syntetyczne; brakuje krótkich, prawdziwych nagrań wzorcowych (pusty pokój, wejście i wyjście, stanie bez ruchu).

---

## 5. R&D: wybory, odrzucone alternatywy, nieudane eksperymenty

### Decyzje i powody

| Temat | Wybór | Odrzucone / wcześniejsze | Powód i dowód |
| --- | --- | --- | --- |
| Firmware | Własny, ESP-IDF 5.x, ESP-NOW | ESP32-CSI-Tool (wymaga ESP-IDF v4.3); pierwsze płytki z Arduino | Odbiornik potrzebuje pól `payload` / `payload_len` w `wifi_csi_info_t`, których nie ma w ESP-IDF 4.3. Znacznik w treści pakietu pozwala odfiltrować obcy ruch, a numer kolejny policzyć zgubione. Nagrania z Arduino miały czas rozjechany ok. 1,7× i etykiety odgadnięte z samego sygnału, więc je usunęliśmy |
| Modulacja nadajnika | HT20 MCS0 wymuszone | domyślne ESP-NOW (1 Mb/s, 802.11b) | W 802.11b odbiornik nie dostaje CSI z HT-LTF |
| Skala amplitud | Normalizacja każdego pola LTF osobno | normalizacja całego pakietu | Skala HT-LTF/LLTF przeskakiwała w nagraniach między ok. 1,9 a 0,95. Po poprawce (commit `0a351a8`, razem z cechą MAD) osoba stojąca na linii płytek była wykrywana w ok. 40% próbek (wcześniej prawie nigdy), pusty pokój w 0% |
| Blokada AGC | Normalizacja w programie | `esp_csi_gain_ctrl` na ESP32 | Na klasycznym ESP32 komponent ma pustą bibliotekę; blokada działa tylko na S3/C3/C5/C6/C61 |
| Cecha ruchu | MAD (odporna) | odchylenie standardowe | Jeden zniekształcony pakiet podbijał ruch w całym oknie |
| Port szeregowy | 921600 bodów (Custom UART) | 115200 | Linia CSI ma 800–900 znaków; przy 115200 bodach 10 pakietów/s zajmowało ok. 70% łącza, czyli prawie bez zapasu. W ESP-IDF 5.x prędkość konsoli da się zmienić tylko przy „Custom UART” |
| Wypisywanie z callbacka | Kolejka + osobne zadanie | `printf` w callbacku Wi-Fi | Blokował stos Wi-Fi i gubił pakiety |
| Pierwsze bajty bufora CSI | Zerowane | zostawione | Na ESP32 pierwsze 4 bajty są nieprawidłowe (`first_word_invalid`) i dawały stałe „śmieciowe” podnośne |
| Detektor upadków | Usunięty | wersja wyłączona domyślnie | Niezwalidowany na prawdziwych danych; nie chcieliśmy zostawiać funkcji, której działania nie potrafimy wykazać |
| Backend | Rust | Python (prototyp) | Patrz [sekcja 6](#6-praca-z-ai). Zachowane formaty nagrań, kalibracji i konfiguracji; nagrania wzorcowe dają te same progi i decyzje |
| Alarm | Latarka telefonu przez Chrome i `adb reverse` | adres IP komputera zamiast `localhost` | Chrome zezwala na aparat (a więc latarkę) tylko na bezpiecznych originach; `localhost` takim jest |

### Porównanie parametrów (synteza)

Wynik `wifi-sensing experiment tests/data/*.tsv --grid detectors.presence.margin=... --grid detectors.presence.window_s=...` na trzech nagraniach syntetycznych (2026-12-02). Pokazuje kompromis między szybkością a fałszywymi alarmami: niski margines i długie okno psują specyficzność, wysoki margines i długie okno wydłużają opóźnienie.

| Margines | Okno [s] | Dokładność 3 klas | Czułość | Specyficzność | Fałszywe alarmy | FA / h | Mediana opóźnienia wykrycia [s] |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1,0 | 0,5 | 98,6% | 100,0% | 98,3% | 6 | 215,8 | 0,10 |
| 1,0 | 1 | 90,8% | 100,0% | 85,7% | 11 | 395,6 | 0,20 |
| 1,0 | 2 | 68,2% | 100,0% | 51,2% | 7 | 251,8 | 1,10 |
| 1,5 | 0,5 | 99,7% | 100,0% | 99,7% | 3 | 107,9 | 0,10 |
| **1,5 (domyślne)** | **1** | **100,0%** | **100,0%** | **100,0%** | **0** | **0,0** | **0,40** |
| 1,5 | 2 | 100,0% | 100,0% | 100,0% | 0 | 0,0 | 1,60 |
| 2 | 0,5 | 100,0% | 100,0% | 100,0% | 0 | 0,0 | 0,10 |
| 2 | 1 | 100,0% | 100,0% | 100,0% | 0 | 0,0 | 0,60 |
| 3 | 1 | 100,0% | 100,0% | 100,0% | 0 | 0,0 | 0,60 |
| 3 | 2 | 100,0% | 100,0% | 100,0% | 0 | 0,0 | 2,10 |
| 5 | 0,5 | 99,9% | 100,0% | 100,0% | 0 | 0,0 | 0,20 |
| 5 | 1 | 100,0% | 100,0% | 100,0% | 0 | 0,0 | 0,80 |

Dane syntetyczne ułatwiają zadanie, więc na prawdziwych nagraniach wybór domyślnych wartości trzeba potwierdzić poleceniem `experiment` (parametry są podawane w `--grid`).

### Nieudane eksperymenty i wnioski

- **Pomijanie AGC.** Pierwsza wersja analizy porównywała bezwzględne amplitudy, więc skoki wzmocnienia udawały ruch. Wniosek: dane z prawdziwego sprzętu trzeba oglądać (spektrogram, stosunek pól LTF), a nie ufać wyłącznie testom na danych syntetycznych.
- **Etykiety zgadywane z sygnału.** Nagrania z płytek Arduino miały etykiety odgadnięte z sygnału, więc ocena na nich byłaby kołowa; usunęliśmy je razem z danymi testowymi z nich zrobionymi.
- **Detektor upadków.** Przeniesiony do nowego interfejsu i wyłączony domyślnie, bo nie został zwalidowany na prawdziwych danych; usunięty.
- **Opóźnienie odbioru.** Pierwsze nagrania z płytek miały do 44 s opóźnienia względem czasu ESP32, co przesuwa stany i etykiety względem tego, co działo się w pokoju. Dodaliśmy kontrolę opóźnienia (`serial_lag`, `max_lag_s` w ocenie) i zwiększyliśmy prędkość portu do 921600 bodów.

---

## 6. Praca z AI

Korzystaliśmy z AI intensywnie i świadomie. Poniżej: z czego i do czego, ile to kosztowało, gdzie AI **wyraźnie pomogło**, gdzie zawiodło i jakie wnioski z tego wyciągnęliśmy.

### Narzędzia i zastosowania

| Narzędzie | Model | Do czego | Przybliżone zużycie |
| --- | --- | --- | --- |
| Claude Code | Claude Opus 5.5 (Medium / High / Extra High) | plany implementacji i złożony kod (firmware, backend, przepisanie na Rust, frontend) | ok. 242 zapytania, ok. 0,5 mln tokenów wyjściowych, ok. 45 mln tokenów kontekstu (prawie całość z cache) |
| Claude Code | Claude Sonnet 5.5 (Medium / High) | proste zapytania i zadania | ok. 19 zapytań, ok. 16 tys. tokenów wyjściowych, ok. 1,5 mln tokenów kontekstu |
| Codex | GPT-6 Astra | weryfikacja przepisanego na Rust backendu i rozwiązanie problemów z synchronizacją frontendu | _do uzupełnienia_ |
| Gemini | Hydrogen | tłumaczenie wymagań z polskiego na angielski i zwiększanie precyzji promptów | _do uzupełnienia_ |
| Gemini | Neon | analiza logów z narzędzia „Diagnostyka sieci bezprzewodowej” w celu znalezienia najmniej obciążonego kanału 2,4 GHz | _do uzupełnienia_ |
| Perplexity AI | Sonnet 5.5 Thinking | przygotowanie środowiska z uwzględnieniem aktualnej dokumentacji i stanu wiedzy | _do uzupełnienia_ |

Liczby dla Claude Code pochodzą z lokalnych logów sesji (`~/.claude/projects`) z komputera jednego członka zespołu, z okresu 2026-12-01 10:06 do 2026-12-02 08:42 (UTC). Są **zaniżone**, bo nie obejmują ewentualnych sesji z innych komputerów. Tokeny kontekstu to suma tokenów wejściowych, odczytanych z cache i zapisanych do cache; ich duża liczba wynika z wielokrotnego odczytywania tego samego kodu w długich sesjach, a nie z jednorazowego rozmiaru zadań.

### Gdzie AI wyraźnie pomogło

- **Firmware i backend: duże kawałki kodu wygenerowało AI, a my je zweryfikowaliśmy i przetestowaliśmy w pomieszczeniach do tego przeznaczonych.** Dzięki temu pierwszy działający układ nadajnik → odbiornik → analiza powstał w ciągu kilku godzin od pierwszego commita (historia z 2026-12-01). Kod sprawdzaliśmy na prawdziwych płytkach i nagraniach, a nie tylko czytaniem.
- **Przepisanie backendu z Pythona na Rust w całości przez AI.** Po uzyskaniu działającego prototypu w Pythonie AI przepisało cały backend na Rust, **pomyślnie przechodząc wszystkie testy jednostkowe** (obecnie 131 testów w `cargo test --workspace`). Zachowane są formaty plików, a nagrania wzorcowe dają dokładnie te same progi i decyzje co wersja Python (obliczenia sum, mediany, percentyla i odchylenia odtwarzają numpy). To zadanie, które ręcznie zajęłoby wielokrotnie więcej czasu.
- **Frontend w czystym HTML/JS/CSS w całości wygenerowany przez AI** (ok. 1,9 tys. linii: panel, wykresy rysowane na `canvas`, spektrogram, strona latarki), bez gotowych bibliotek. Zastosowaliśmy zasadę **ograniczonego zaufania**: kod od AI traktowaliśmy jak kod nieznanego autora, więc wszyscy członkowie zespołu go przeglądali i sprawdzali w działaniu.
- **Druga opinia od innego modelu.** Codex (GPT-6 Astra) zweryfikował przepisany backend i pomógł rozwiązać problemy z synchronizacją frontendu. Weryfikacja przez model z innej rodziny wyłapuje inne błędy niż samokontrola jednego modelu.
- **Praca z wymaganiami i promptami.** Gemini (Hydrogen) tłumaczył wymagania na angielski i zwiększał precyzję promptów, co poprawiało jakość wyników w pozostałych narzędziach.
- **Wybór kanału.** Gemini (Neon) przeanalizował logi „Diagnostyki sieci bezprzewodowej” i wskazał najmniej obciążony kanał 2,4 GHz, co jest wymogiem instrukcji organizatorów i zmniejsza zakłócenia dla innych zespołów.
- **Środowisko.** Perplexity (Sonnet 5.5 Thinking) pomogło przygotować środowisko z aktualną dokumentacją, co ograniczyło walkę z wersjami narzędzi.
- **Dokumentacja.** Także ten README powstał z dużym udziałem AI, które pomogło zsyntetyzować obszerny kod Rust (ok. 8,5 tys. linii, bez testów) w zrozumiały opis. Liczby w sekcjach „Wyniki” i „Licencje” wygenerowano poleceniami z repozytorium (`cargo test`, `evaluate`, `experiment`, `cargo metadata`) i nie pochodzą z pamięci modelu.

### Gdzie AI zawiodło: AGC

**Początkowa implementacja analizy danych z odbiornika nie uwzględniała AGC**, czyli sprzętowego automatycznego sterowania wzmocnieniem. AGC powoduje skoki amplitudy niezwiązane z ruchem człowieka ([2.4](#24-agc-najważniejsza-pułapka-sprzętowa)). AI porównywało bezwzględne amplitudy, więc skoki wzmocnienia były interpretowane jako ruch, co dawało **niepoprawne wyniki pomiarowe i anomalie**.

Dlaczego było to trudne do znalezienia:
- kod był formalnie poprawny i przechodził testy na danych syntetycznych, które nie odtwarzają skoków skali z prawdziwych płytek (symulator losuje jeden mnożnik na pakiet),
- objaw (fałszywe „ruchy”) łatwo pomylić ze zwykłym szumem otoczenia albo błędem kalibracji, a nie z brakującym modelem zjawiska sprzętowego,
- przyczynę ujawniło dopiero obejrzenie prawdziwych nagrań: stosunek skali pól LTF skacze między ok. 1,9 a 0,95.

**Znalezienie tego przeoczenia zajęło nam dużą ilość czasu.** Poprawka (normalizacja AGC osobno dla każdego pola LTF, wprowadzona razem z AI w commicie `0a351a8`, wraz z cechą MAD) zmieniła wyniki z „osoba na linii płytek prawie nigdy niewykrywana” na obecność w ok. 40% próbek przy 0% fałszywych w pustym pokoju.

Inny przykład: **detektor upadków** (kod współtworzony z AI) został przeniesiony do nowego interfejsu, ale nigdy nie zwalidowaliśmy go na prawdziwych danych, więc go usunęliśmy.

### Wnioski

1. AI świetnie radzi sobie z **objętością i przekładem** (przepisanie backendu, frontend, dokumentacja), ale **nie zna kaprysów konkretnego sprzętu** (AGC, nieprawidłowe pierwsze bajty bufora CSI, domyślna szybkość ESP-NOW, ignorowana prędkość konsoli w ESP-IDF 5.x). Takie rzeczy odkrywa się dopiero na płytkach.
2. **Testy na danych syntetycznych nie wystarczą.** Przepisanie na Rust przeszło wszystkie testy, a mimo to model zjawiska (AGC) był niepełny, bo testy odtwarzały to, co symulator potrafił wygenerować. Potrzebne są prawdziwe nagrania wzorcowe.
3. **Zasada ograniczonego zaufania działa:** czytanie kodu od AI, testy w pomieszczeniu i druga opinia od innego modelu ujawniały błędy, których jeden model nie widział.
4. **Prośba o precyzję się opłaca:** doprecyzowane prompty (po angielsku, z konkretnymi ograniczeniami sprzętowymi) dawały lepszy kod niż ogólne polecenia.
5. W repozytorium nie ma wendorowanych ani skopiowanych źródeł cudzych projektów: zewnętrzny kod wchodzi wyłącznie jako zależności z Cargo i ESP Component Registry (sekcja [7](#7-licencje-i-zależności)).

---

## 7. Licencje i zależności

Licencja projektu: **MIT** (plik [LICENSE](LICENSE) oraz pole `license` w [Cargo.toml](Cargo.toml)). Dotyczy kodu, dokumentacji i nagrań syntetycznych w `tests/data/`. Pliki PDF organizatorów w katalogu głównym (instrukcja i zasady oceniania) są materiałami organizatorów i nie są objęte licencją projektu.

Klasyfikacja według punktu 7 zasad: **zielona** (MIT, BSD, Apache-2.0, ISC), **żółta** (GPL, LGPL, MPL, AGPL), **czerwona** (brak licencji, licencje niekomercyjne, kod bez podania źródła).

**Podsumowanie:**

| Kategoria | Liczba | Co |
| --- | --- | --- |
| Zielona | 184 crates Rust + 2 komponenty ESP | biblioteki Rust (w tym dwie podwójnie licencjonowane, gdzie wybieramy wariant MIT), ESP-IDF, `esp_csi_gain_ctrl` |
| Żółta | 1 biblioteka | `serialport` (MPL-2.0); do tego narzędzie poza kodem: `esptool` (GPL-2.0-or-later) |
| Czerwona | 0 | brak |
| Modele ML | 0 | projekt nie używa modeli uczenia maszynowego, cała analiza to klasyczne przetwarzanie sygnałów |
| Zbiory danych | 0 zewnętrznych | jedyne dane to nagrania syntetyczne w `tests/data/`, wygenerowane przez nas (MIT) |

**`serialport` (MPL-2.0, kategoria żółta):** używany niezmodyfikowany, jako zależność Cargo (do odczytu portu szeregowego odbiornika). MPL-2.0 ma charakter plikowy: nie zmieniamy plików biblioteki, a jej kod źródłowy i licencja są dostępne pod linkiem poniżej, więc warunki licencji są spełnione.

### Biblioteki Rust (zależności bezpośrednie)

Źródło: [Cargo.toml](Cargo.toml) i `Cargo.lock`; licencje odczytane poleceniem `cargo metadata` (2026-12-02).

| Biblioteka | Wersja | Do czego | Licencja | Kategoria |
| --- | --- | --- | --- | --- |
| [serde](https://github.com/serde-rs/serde) | 1.0.229 | serializacja (nagrania, kalibracje, wyniki, komunikaty panelu) | MIT OR Apache-2.0 | zielona |
| [serde_json](https://github.com/serde-rs/json) | 1.0.154 | JSON | MIT OR Apache-2.0 | zielona |
| [toml](https://github.com/toml-rs/toml) | 0.8.23 | pliki konfiguracji | MIT OR Apache-2.0 | zielona |
| [chrono](https://github.com/chronotope/chrono) | 0.4.45 | znaczniki czasu w nazwach plików | MIT OR Apache-2.0 | zielona |
| [rand](https://github.com/rust-random/rand) | 0.8.8 | symulator | MIT OR Apache-2.0 | zielona |
| [rand_distr](https://github.com/rust-random/rand) | 0.4.3 | rozkłady losowe w symulatorze | MIT OR Apache-2.0 | zielona |
| [rand_pcg](https://github.com/rust-random/rand) | 0.3.1 | generator liczb losowych | MIT OR Apache-2.0 | zielona |
| [serialport](https://github.com/serialport/serialport-rs) | 4.10.1 | port szeregowy odbiornika ESP32 | **MPL-2.0** | **żółta** |
| [glob](https://github.com/rust-lang/glob) | 0.3.4 | wzorce plików `nagrania/*.tsv` | MIT OR Apache-2.0 | zielona |
| [axum](https://github.com/tokio-rs/axum) | 0.8.9 | serwer HTTP/SSE panelu i latarki | MIT | zielona |
| [tokio](https://github.com/tokio-rs/tokio) | 1.54.1 | środowisko asynchroniczne | MIT | zielona |
| [futures-util](https://github.com/rust-lang/futures-rs) | 0.3.34 | strumienie SSE | MIT OR Apache-2.0 | zielona |
| [rust-embed](https://pyrossh.dev/repos/rust-embed) | 8.14.0 | wbudowanie frontendu w program | MIT | zielona |
| [base64](https://github.com/marshallpierce/rust-base64) | 0.22.1 | dane spektrogramu w komunikatach panelu | MIT OR Apache-2.0 | zielona |
| [open](https://github.com/Byron/open-rs) | 5.4.5 | otwieranie przeglądarki | MIT | zielona |
| [clap](https://github.com/clap-rs/clap) | 4.6.10 | linia poleceń | MIT OR Apache-2.0 | zielona |
| [ctrlc](https://github.com/Detegr/rust-ctrlc) | 3.5.3 | obsługa Ctrl+C | MIT OR Apache-2.0 | zielona |
| [crossterm](https://github.com/crossterm-rs/crossterm) | 0.28.1 | klawisze w trybie `torch` | MIT | zielona |
| [tower](https://github.com/tower-rs/tower) | 0.5.3 | tylko testy | MIT | zielona |
| [http-body-util](https://github.com/hyperium/http-body) | 0.1.5 | tylko testy | MIT | zielona |
| [tempfile](https://github.com/Stebalien/tempfile) | 3.27.0 | tylko testy | MIT OR Apache-2.0 | zielona |

### Wszystkie zależności pośrednie (Rust)

Pełna lista **185 crates** z `Cargo.lock`, wraz z zależnościami warunkowymi dla wszystkich platform (Windows, Linux, macOS). Przy licencjach podwójnych (`A OR B`) korzystamy z wariantu permisywnego; wyjątki z dodatkowym wariantem copyleft są opisane w kolumnie „Uwagi”. Licencje spoza listy przykładów z punktu 7 (Zlib, Unicode-3.0, BSL-1.0, Unlicense, wyjątek LLVM do Apache-2.0) są permisywne, więc traktujemy je jak kategorię zieloną.

<details>
<summary>Rozwiń pełną listę 185 crates z licencjami</summary>

| Crate | Wersja | Licencja | Kategoria §7 | Uwagi |
|---|---|---|---|---|
| [android_system_properties](https://crates.io/crates/android_system_properties) | 0.1.6 | MIT OR Apache-2.0 | zielona |  |
| [anstream](https://crates.io/crates/anstream) | 1.0.0 | MIT OR Apache-2.0 | zielona |  |
| [anstyle](https://crates.io/crates/anstyle) | 1.0.14 | MIT OR Apache-2.0 | zielona |  |
| [anstyle-parse](https://crates.io/crates/anstyle-parse) | 1.0.0 | MIT OR Apache-2.0 | zielona |  |
| [anstyle-query](https://crates.io/crates/anstyle-query) | 1.1.5 | MIT OR Apache-2.0 | zielona |  |
| [anstyle-wincon](https://crates.io/crates/anstyle-wincon) | 3.0.11 | MIT OR Apache-2.0 | zielona |  |
| [atomic-waker](https://crates.io/crates/atomic-waker) | 1.1.2 | Apache-2.0 OR MIT | zielona |  |
| [autocfg](https://crates.io/crates/autocfg) | 1.5.1 | Apache-2.0 OR MIT | zielona |  |
| [axum](https://crates.io/crates/axum) | 0.8.9 | MIT | zielona |  |
| [axum-core](https://crates.io/crates/axum-core) | 0.5.6 | MIT | zielona |  |
| [base64](https://crates.io/crates/base64) | 0.22.1 | MIT OR Apache-2.0 | zielona |  |
| [bitflags](https://crates.io/crates/bitflags) | 1.3.2 | MIT/Apache-2.0 | zielona |  |
| [bitflags](https://crates.io/crates/bitflags) | 2.13.2 | MIT OR Apache-2.0 | zielona |  |
| [block-buffer](https://crates.io/crates/block-buffer) | 0.12.1 | MIT OR Apache-2.0 | zielona |  |
| [block2](https://crates.io/crates/block2) | 0.6.2 | MIT | zielona |  |
| [bumpalo](https://crates.io/crates/bumpalo) | 3.20.4 | MIT OR Apache-2.0 | zielona |  |
| [bytes](https://crates.io/crates/bytes) | 1.12.2 | MIT | zielona |  |
| [cc](https://crates.io/crates/cc) | 1.12.0 | MIT OR Apache-2.0 | zielona |  |
| [cfg-if](https://crates.io/crates/cfg-if) | 1.0.5 | MIT OR Apache-2.0 | zielona |  |
| [cfg_aliases](https://crates.io/crates/cfg_aliases) | 0.2.2 | MIT | zielona |  |
| [chrono](https://crates.io/crates/chrono) | 0.4.45 | MIT OR Apache-2.0 | zielona |  |
| [clap](https://crates.io/crates/clap) | 4.6.10 | MIT OR Apache-2.0 | zielona |  |
| [clap_builder](https://crates.io/crates/clap_builder) | 4.6.10 | MIT OR Apache-2.0 | zielona |  |
| [clap_derive](https://crates.io/crates/clap_derive) | 4.6.9 | MIT OR Apache-2.0 | zielona |  |
| [clap_lex](https://crates.io/crates/clap_lex) | 1.1.2 | MIT OR Apache-2.0 | zielona |  |
| [colorchoice](https://crates.io/crates/colorchoice) | 1.0.5 | MIT OR Apache-2.0 | zielona |  |
| [const-oid](https://crates.io/crates/const-oid) | 0.10.3 | Apache-2.0 OR MIT | zielona |  |
| [core-foundation](https://crates.io/crates/core-foundation) | 0.10.1 | MIT OR Apache-2.0 | zielona |  |
| [core-foundation-sys](https://crates.io/crates/core-foundation-sys) | 0.8.7 | MIT OR Apache-2.0 | zielona |  |
| [cpufeatures](https://crates.io/crates/cpufeatures) | 0.3.1 | MIT OR Apache-2.0 | zielona |  |
| [crossterm](https://crates.io/crates/crossterm) | 0.28.1 | MIT | zielona |  |
| [crossterm_winapi](https://crates.io/crates/crossterm_winapi) | 0.9.1 | MIT | zielona |  |
| [crypto-common](https://crates.io/crates/crypto-common) | 0.2.2 | MIT OR Apache-2.0 | zielona |  |
| [ctrlc](https://crates.io/crates/ctrlc) | 3.5.3 | MIT/Apache-2.0 | zielona |  |
| [digest](https://crates.io/crates/digest) | 0.11.3 | MIT OR Apache-2.0 | zielona |  |
| [dispatch2](https://crates.io/crates/dispatch2) | 0.3.1 | Zlib OR Apache-2.0 OR MIT | zielona |  |
| [equivalent](https://crates.io/crates/equivalent) | 1.0.3 | Apache-2.0 OR MIT | zielona |  |
| [errno](https://crates.io/crates/errno) | 0.3.15 | MIT OR Apache-2.0 | zielona |  |
| [fastrand](https://crates.io/crates/fastrand) | 2.5.0 | Apache-2.0 OR MIT | zielona | tylko testy (dev-dependencies) |
| [find-msvc-tools](https://crates.io/crates/find-msvc-tools) | 0.1.16 | MIT OR Apache-2.0 | zielona |  |
| [foldhash](https://crates.io/crates/foldhash) | 0.2.0 | Zlib | zielona |  |
| [form_urlencoded](https://crates.io/crates/form_urlencoded) | 1.2.3 | MIT OR Apache-2.0 | zielona |  |
| [futures-core](https://crates.io/crates/futures-core) | 0.3.34 | MIT OR Apache-2.0 | zielona |  |
| [futures-macro](https://crates.io/crates/futures-macro) | 0.3.34 | MIT OR Apache-2.0 | zielona |  |
| [futures-task](https://crates.io/crates/futures-task) | 0.3.34 | MIT OR Apache-2.0 | zielona |  |
| [futures-util](https://crates.io/crates/futures-util) | 0.3.34 | MIT OR Apache-2.0 | zielona |  |
| [getrandom](https://crates.io/crates/getrandom) | 0.2.17 | MIT OR Apache-2.0 | zielona |  |
| [getrandom](https://crates.io/crates/getrandom) | 0.4.3 | MIT OR Apache-2.0 | zielona | tylko testy (dev-dependencies) |
| [glob](https://crates.io/crates/glob) | 0.3.4 | MIT OR Apache-2.0 | zielona |  |
| [hashbrown](https://crates.io/crates/hashbrown) | 0.17.2 | MIT OR Apache-2.0 | zielona |  |
| [heck](https://crates.io/crates/heck) | 0.5.0 | MIT OR Apache-2.0 | zielona |  |
| [http](https://crates.io/crates/http) | 1.6.0 | MIT OR Apache-2.0 | zielona |  |
| [http-body](https://crates.io/crates/http-body) | 1.1.0 | MIT | zielona |  |
| [http-body-util](https://crates.io/crates/http-body-util) | 0.1.5 | MIT | zielona |  |
| [httparse](https://crates.io/crates/httparse) | 1.10.1 | MIT OR Apache-2.0 | zielona |  |
| [httpdate](https://crates.io/crates/httpdate) | 1.0.3 | MIT OR Apache-2.0 | zielona |  |
| [hybrid-array](https://crates.io/crates/hybrid-array) | 0.4.15 | MIT OR Apache-2.0 | zielona |  |
| [hyper](https://crates.io/crates/hyper) | 1.13.0 | MIT | zielona |  |
| [hyper-util](https://crates.io/crates/hyper-util) | 0.1.21 | MIT | zielona |  |
| [iana-time-zone](https://crates.io/crates/iana-time-zone) | 0.1.65 | MIT OR Apache-2.0 | zielona |  |
| [iana-time-zone-haiku](https://crates.io/crates/iana-time-zone-haiku) | 0.1.2 | MIT OR Apache-2.0 | zielona |  |
| [indexmap](https://crates.io/crates/indexmap) | 2.14.2 | Apache-2.0 OR MIT | zielona |  |
| [io-kit-sys](https://crates.io/crates/io-kit-sys) | 0.4.1 | MIT / Apache-2.0 | zielona |  |
| [is-docker](https://crates.io/crates/is-docker) | 0.2.0 | MIT | zielona |  |
| [is-wsl](https://crates.io/crates/is-wsl) | 0.4.0 | MIT | zielona |  |
| [is_terminal_polyfill](https://crates.io/crates/is_terminal_polyfill) | 1.70.2 | MIT OR Apache-2.0 | zielona |  |
| [itoa](https://crates.io/crates/itoa) | 1.0.19 | MIT OR Apache-2.0 | zielona |  |
| [js-sys](https://crates.io/crates/js-sys) | 0.3.107 | MIT OR Apache-2.0 | zielona |  |
| [libc](https://crates.io/crates/libc) | 0.2.191 | MIT OR Apache-2.0 | zielona |  |
| [libm](https://crates.io/crates/libm) | 0.2.16 | MIT | zielona |  |
| [libudev](https://crates.io/crates/libudev) | 0.3.0 | MIT | zielona |  |
| [libudev-sys](https://crates.io/crates/libudev-sys) | 0.1.4 | MIT | zielona |  |
| [linux-raw-sys](https://crates.io/crates/linux-raw-sys) | 0.12.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | zielona | tylko testy (dev-dependencies) |
| [linux-raw-sys](https://crates.io/crates/linux-raw-sys) | 0.4.15 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | zielona |  |
| [lock_api](https://crates.io/crates/lock_api) | 0.4.14 | MIT OR Apache-2.0 | zielona |  |
| [log](https://crates.io/crates/log) | 0.4.35 | MIT OR Apache-2.0 | zielona |  |
| [mach2](https://crates.io/crates/mach2) | 0.4.3 | BSD-2-Clause OR MIT OR Apache-2.0 | zielona |  |
| [matchit](https://crates.io/crates/matchit) | 0.8.4 | MIT AND BSD-3-Clause | zielona |  |
| [memchr](https://crates.io/crates/memchr) | 2.8.3 | Unlicense OR MIT | zielona |  |
| [mime](https://crates.io/crates/mime) | 0.3.18 | MIT OR Apache-2.0 | zielona |  |
| [mime_guess](https://crates.io/crates/mime_guess) | 2.0.5 | MIT | zielona |  |
| [mio](https://crates.io/crates/mio) | 1.2.5 | MIT | zielona |  |
| [nix](https://crates.io/crates/nix) | 0.26.4 | MIT | zielona |  |
| [nix](https://crates.io/crates/nix) | 0.32.0 | MIT | zielona |  |
| [num-traits](https://crates.io/crates/num-traits) | 0.2.19 | MIT OR Apache-2.0 | zielona |  |
| [objc2](https://crates.io/crates/objc2) | 0.6.5 | MIT | zielona |  |
| [objc2-encode](https://crates.io/crates/objc2-encode) | 4.1.0 | MIT | zielona |  |
| [once_cell](https://crates.io/crates/once_cell) | 1.21.4 | MIT OR Apache-2.0 | zielona |  |
| [once_cell_polyfill](https://crates.io/crates/once_cell_polyfill) | 1.70.2 | MIT OR Apache-2.0 | zielona |  |
| [open](https://crates.io/crates/open) | 5.4.5 | MIT | zielona |  |
| [parking_lot](https://crates.io/crates/parking_lot) | 0.12.5 | MIT OR Apache-2.0 | zielona |  |
| [parking_lot_core](https://crates.io/crates/parking_lot_core) | 0.9.12 | MIT OR Apache-2.0 | zielona |  |
| [percent-encoding](https://crates.io/crates/percent-encoding) | 2.3.2 | MIT OR Apache-2.0 | zielona |  |
| [pin-project-lite](https://crates.io/crates/pin-project-lite) | 0.2.18 | Apache-2.0 OR MIT | zielona |  |
| [pkg-config](https://crates.io/crates/pkg-config) | 0.3.34 | MIT OR Apache-2.0 | zielona |  |
| [ppv-lite86](https://crates.io/crates/ppv-lite86) | 0.2.21 | MIT OR Apache-2.0 | zielona |  |
| [proc-macro2](https://crates.io/crates/proc-macro2) | 1.0.107 | MIT OR Apache-2.0 | zielona |  |
| [quote](https://crates.io/crates/quote) | 1.0.47 | MIT OR Apache-2.0 | zielona |  |
| [r-efi](https://crates.io/crates/r-efi) | 6.0.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later | zielona | tylko cel UEFI, nie budowany u nas; wybieramy MIT |
| [rand](https://crates.io/crates/rand) | 0.8.8 | MIT OR Apache-2.0 | zielona |  |
| [rand_chacha](https://crates.io/crates/rand_chacha) | 0.3.1 | MIT OR Apache-2.0 | zielona |  |
| [rand_core](https://crates.io/crates/rand_core) | 0.6.4 | MIT OR Apache-2.0 | zielona |  |
| [rand_distr](https://crates.io/crates/rand_distr) | 0.4.3 | MIT OR Apache-2.0 | zielona |  |
| [rand_pcg](https://crates.io/crates/rand_pcg) | 0.3.1 | MIT OR Apache-2.0 | zielona |  |
| [redox_syscall](https://crates.io/crates/redox_syscall) | 0.5.18 | MIT | zielona |  |
| [rust-embed](https://crates.io/crates/rust-embed) | 8.14.0 | MIT | zielona |  |
| [rust-embed-impl](https://crates.io/crates/rust-embed-impl) | 8.14.0 | MIT | zielona |  |
| [rust-embed-utils](https://crates.io/crates/rust-embed-utils) | 8.14.0 | MIT | zielona |  |
| [rustix](https://crates.io/crates/rustix) | 0.38.44 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | zielona |  |
| [rustix](https://crates.io/crates/rustix) | 1.1.6 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | zielona | tylko testy (dev-dependencies) |
| [rustversion](https://crates.io/crates/rustversion) | 1.0.23 | MIT OR Apache-2.0 | zielona |  |
| [ryu](https://crates.io/crates/ryu) | 1.0.23 | Apache-2.0 OR BSL-1.0 | zielona |  |
| [same-file](https://crates.io/crates/same-file) | 1.0.6 | Unlicense/MIT | zielona |  |
| [scopeguard](https://crates.io/crates/scopeguard) | 1.2.0 | MIT OR Apache-2.0 | zielona |  |
| [serde](https://crates.io/crates/serde) | 1.0.229 | MIT OR Apache-2.0 | zielona |  |
| [serde_core](https://crates.io/crates/serde_core) | 1.0.229 | MIT OR Apache-2.0 | zielona |  |
| [serde_derive](https://crates.io/crates/serde_derive) | 1.0.229 | MIT OR Apache-2.0 | zielona |  |
| [serde_json](https://crates.io/crates/serde_json) | 1.0.154 | MIT OR Apache-2.0 | zielona |  |
| [serde_path_to_error](https://crates.io/crates/serde_path_to_error) | 0.1.20 | MIT OR Apache-2.0 | zielona |  |
| [serde_spanned](https://crates.io/crates/serde_spanned) | 0.6.9 | MIT OR Apache-2.0 | zielona |  |
| [serde_urlencoded](https://crates.io/crates/serde_urlencoded) | 0.7.1 | MIT/Apache-2.0 | zielona |  |
| [serialport](https://crates.io/crates/serialport) | 4.10.1 | MPL-2.0 | żółta |  |
| [sha2](https://crates.io/crates/sha2) | 0.11.3 | MIT OR Apache-2.0 | zielona |  |
| [shlex](https://crates.io/crates/shlex) | 2.0.1 | MIT OR Apache-2.0 | zielona |  |
| [signal-hook](https://crates.io/crates/signal-hook) | 0.3.18 | Apache-2.0/MIT | zielona |  |
| [signal-hook-mio](https://crates.io/crates/signal-hook-mio) | 0.2.5 | MIT OR Apache-2.0 | zielona |  |
| [signal-hook-registry](https://crates.io/crates/signal-hook-registry) | 1.4.8 | MIT OR Apache-2.0 | zielona |  |
| [slab](https://crates.io/crates/slab) | 0.4.12 | MIT | zielona |  |
| [smallvec](https://crates.io/crates/smallvec) | 1.16.6 | MIT OR Apache-2.0 | zielona |  |
| [socket2](https://crates.io/crates/socket2) | 0.6.5 | MIT OR Apache-2.0 | zielona |  |
| [strsim](https://crates.io/crates/strsim) | 0.11.1 | MIT | zielona |  |
| [syn](https://crates.io/crates/syn) | 2.0.119 | MIT OR Apache-2.0 | zielona |  |
| [syn](https://crates.io/crates/syn) | 3.0.10 | MIT OR Apache-2.0 | zielona |  |
| [sync_wrapper](https://crates.io/crates/sync_wrapper) | 1.0.2 | Apache-2.0 | zielona |  |
| [tempfile](https://crates.io/crates/tempfile) | 3.27.0 | MIT OR Apache-2.0 | zielona | tylko testy (dev-dependencies) |
| [thiserror](https://crates.io/crates/thiserror) | 2.0.21 | MIT OR Apache-2.0 | zielona |  |
| [thiserror-impl](https://crates.io/crates/thiserror-impl) | 2.0.21 | MIT OR Apache-2.0 | zielona |  |
| [tokio](https://crates.io/crates/tokio) | 1.54.1 | MIT | zielona |  |
| [tokio-macros](https://crates.io/crates/tokio-macros) | 2.7.2 | MIT | zielona |  |
| [toml](https://crates.io/crates/toml) | 0.8.23 | MIT OR Apache-2.0 | zielona |  |
| [toml_datetime](https://crates.io/crates/toml_datetime) | 0.6.11 | MIT OR Apache-2.0 | zielona |  |
| [toml_edit](https://crates.io/crates/toml_edit) | 0.22.27 | MIT OR Apache-2.0 | zielona |  |
| [toml_write](https://crates.io/crates/toml_write) | 0.1.2 | MIT OR Apache-2.0 | zielona |  |
| [tower](https://crates.io/crates/tower) | 0.5.3 | MIT | zielona |  |
| [tower-layer](https://crates.io/crates/tower-layer) | 0.3.3 | MIT | zielona |  |
| [tower-service](https://crates.io/crates/tower-service) | 0.3.3 | MIT | zielona |  |
| [tracing](https://crates.io/crates/tracing) | 0.1.44 | MIT | zielona |  |
| [tracing-core](https://crates.io/crates/tracing-core) | 0.1.36 | MIT | zielona |  |
| [typenum](https://crates.io/crates/typenum) | 1.20.1 | MIT OR Apache-2.0 | zielona |  |
| [unescaper](https://crates.io/crates/unescaper) | 0.1.10 | MIT OR GPL-3.0-only | zielona | tylko Linux (przez serialport); wybieramy MIT |
| [unicase](https://crates.io/crates/unicase) | 2.10.0 | MIT OR Apache-2.0 | zielona |  |
| [unicode-ident](https://crates.io/crates/unicode-ident) | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | zielona |  |
| [utf8parse](https://crates.io/crates/utf8parse) | 0.2.2 | Apache-2.0 OR MIT | zielona |  |
| [walkdir](https://crates.io/crates/walkdir) | 2.5.1 | Unlicense/MIT | zielona |  |
| [wasi](https://crates.io/crates/wasi) | 0.11.1+wasi-snapshot-preview1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | zielona |  |
| [wasm-bindgen](https://crates.io/crates/wasm-bindgen) | 0.2.130 | MIT OR Apache-2.0 | zielona |  |
| [wasm-bindgen-macro](https://crates.io/crates/wasm-bindgen-macro) | 0.2.130 | MIT OR Apache-2.0 | zielona |  |
| [wasm-bindgen-macro-support](https://crates.io/crates/wasm-bindgen-macro-support) | 0.2.130 | MIT OR Apache-2.0 | zielona |  |
| [wasm-bindgen-shared](https://crates.io/crates/wasm-bindgen-shared) | 0.2.130 | MIT OR Apache-2.0 | zielona |  |
| [winapi](https://crates.io/crates/winapi) | 0.3.9 | MIT/Apache-2.0 | zielona |  |
| [winapi-i686-pc-windows-gnu](https://crates.io/crates/winapi-i686-pc-windows-gnu) | 0.4.0 | MIT/Apache-2.0 | zielona |  |
| [winapi-util](https://crates.io/crates/winapi-util) | 0.1.11 | Unlicense OR MIT | zielona |  |
| [winapi-x86_64-pc-windows-gnu](https://crates.io/crates/winapi-x86_64-pc-windows-gnu) | 0.4.0 | MIT/Apache-2.0 | zielona |  |
| [windows-core](https://crates.io/crates/windows-core) | 0.62.2 | MIT OR Apache-2.0 | zielona |  |
| [windows-implement](https://crates.io/crates/windows-implement) | 0.60.2 | MIT OR Apache-2.0 | zielona |  |
| [windows-interface](https://crates.io/crates/windows-interface) | 0.59.3 | MIT OR Apache-2.0 | zielona |  |
| [windows-link](https://crates.io/crates/windows-link) | 0.2.1 | MIT OR Apache-2.0 | zielona |  |
| [windows-result](https://crates.io/crates/windows-result) | 0.4.1 | MIT OR Apache-2.0 | zielona |  |
| [windows-strings](https://crates.io/crates/windows-strings) | 0.5.1 | MIT OR Apache-2.0 | zielona |  |
| [windows-sys](https://crates.io/crates/windows-sys) | 0.52.0 | MIT OR Apache-2.0 | zielona |  |
| [windows-sys](https://crates.io/crates/windows-sys) | 0.59.0 | MIT OR Apache-2.0 | zielona |  |
| [windows-sys](https://crates.io/crates/windows-sys) | 0.61.2 | MIT OR Apache-2.0 | zielona |  |
| [windows-targets](https://crates.io/crates/windows-targets) | 0.52.6 | MIT OR Apache-2.0 | zielona |  |
| [windows_aarch64_gnullvm](https://crates.io/crates/windows_aarch64_gnullvm) | 0.52.6 | MIT OR Apache-2.0 | zielona |  |
| [windows_aarch64_msvc](https://crates.io/crates/windows_aarch64_msvc) | 0.52.6 | MIT OR Apache-2.0 | zielona |  |
| [windows_i686_gnu](https://crates.io/crates/windows_i686_gnu) | 0.52.6 | MIT OR Apache-2.0 | zielona |  |
| [windows_i686_gnullvm](https://crates.io/crates/windows_i686_gnullvm) | 0.52.6 | MIT OR Apache-2.0 | zielona |  |
| [windows_i686_msvc](https://crates.io/crates/windows_i686_msvc) | 0.52.6 | MIT OR Apache-2.0 | zielona |  |
| [windows_x86_64_gnu](https://crates.io/crates/windows_x86_64_gnu) | 0.52.6 | MIT OR Apache-2.0 | zielona |  |
| [windows_x86_64_gnullvm](https://crates.io/crates/windows_x86_64_gnullvm) | 0.52.6 | MIT OR Apache-2.0 | zielona |  |
| [windows_x86_64_msvc](https://crates.io/crates/windows_x86_64_msvc) | 0.52.6 | MIT OR Apache-2.0 | zielona |  |
| [winnow](https://crates.io/crates/winnow) | 0.7.15 | MIT | zielona |  |
| [zerocopy](https://crates.io/crates/zerocopy) | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | zielona |  |
| [zerocopy-derive](https://crates.io/crates/zerocopy-derive) | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | zielona |  |
| [zmij](https://crates.io/crates/zmij) | 1.0.23 | MIT | zielona |  |
</details>

### Firmware ESP32

| Biblioteka | Wersja | Do czego | Licencja | Kategoria |
| --- | --- | --- | --- | --- |
| [ESP-IDF](https://github.com/espressif/esp-idf) (`esp_wifi`, `esp_now`, FreeRTOS, lwIP, …) | 5.x (zalecane ≥ 5.4) | framework firmware'u nadajnika i odbiornika | Apache-2.0 | zielona |
| [espressif/esp_csi_gain_ctrl](https://components.espressif.com/components/espressif/esp_csi_gain_ctrl) | ^0.1.5 | blokada AGC (aktywna tylko na ESP32-S3/C3/C5/C6/C61) | Apache-2.0 | zielona |

ESP-IDF dołącza do firmware'u własne komponenty innych autorów (m.in. FreeRTOS, lwIP, mbedTLS) oraz binarne biblioteki Wi-Fi/PHY Espressifu; pełna lista licencji: [ESP-IDF: Copyright and Licenses](https://docs.espressif.com/projects/esp-idf/en/latest/esp32/COPYRIGHT.html). Komponent `esp_csi_gain_ctrl` jest pobierany z [ESP Component Registry](https://components.espressif.com/) podczas `idf.py set-target` (nie jest wkopiowany do repozytorium).

**Materiały referencyjne, których kodu nie używamy:**

| Projekt | Licencja | Uwagi |
| --- | --- | --- |
| [ESP32-CSI-Tool](https://github.com/StevenMHernandez/ESP32-CSI-Tool) | MIT | Polecany w instrukcji organizatorów. Nie ma go w repozytorium ani w zależnościach: wymaga ESP-IDF v4.3, a nasz odbiornik potrzebuje pól dostępnych dopiero w ESP-IDF 5.x |
| [esp-csi](https://github.com/espressif/esp-csi) | Apache-2.0 | Przykłady Espressifu, używane jako materiał referencyjny. W repozytorium nie ma wkopiowanych plików z tego projektu; fragmenty wzorowane na jego przykładach podlegają Apache-2.0 |

### Demo wizualizatora (opcjonalne)

[demo_visualiser/app.py](demo_visualiser/app.py): okno, którego tło jest białe (ktoś jest) lub czarne (pusto); samodzielny skrypt niepołączony z detektorem.

| Komponent | Licencja | Kategoria |
| --- | --- | --- |
| [Python](https://www.python.org/) 3 z modułem `tkinter` (tylko biblioteka standardowa) | [PSF License](https://docs.python.org/3/license.html) | zielona (permisywna, podobna do BSD) |
| [Tcl/Tk](https://www.tcl-lang.org/) (używane przez `tkinter`) | [Tcl/Tk License](https://www.tcl-lang.org/software/tcltk/license.html) (w stylu BSD) | zielona (permisywna) |

### Frontend (panel i latarka)

Brak zewnętrznych bibliotek JavaScript, czcionek i CDN: `frontend/static/` i `torch.html` to kod własny (czcionki systemowe, ikona jako wbudowany SVG, wykresy rysowane na `canvas`).

### Narzędzia (nie są częścią kodu ani produktu)

| Narzędzie | Do czego | Licencja |
| --- | --- | --- |
| [Rust toolchain](https://www.rust-lang.org/) (`rustc`, `cargo`) | kompilacja programu | MIT OR Apache-2.0 |
| [esptool](https://github.com/espressif/esptool) | wgrywanie firmware'u (wywoływane przez `idf.py flash` jako osobny program, nie linkowane) | GPL-2.0-or-later (kategoria żółta; nie jest częścią naszego kodu) |
| [adb](https://developer.android.com/tools/releases/platform-tools) | przekierowanie portu dla latarki (`adb reverse`) | Apache-2.0 (źródła AOSP) |

---

## 8. Struktura repozytorium i testy

```text
Cargo.toml              workspace Rust
crates/
  wifi-sensing/         biblioteka: potok, filtry, detektor obecności, formaty, źródła, symulator
  wifi-eval/            ocena skuteczności i eksperymenty (evaluate, experiment)
  wifi-panel/           panel webowy (HTTP + SSE), most potok → przeglądarka, latarka telefonu
  wifi-cli/             program `wifi-sensing` (clap)
frontend/static/        panel: HTML/CSS/JS bez budowania
torch.html              strona latarki dla telefonu
configs/default.toml    domyślna konfiguracja
tests/data/             nagrania wzorcowe (syntetyczne) i oczekiwane wyniki
esp-idf/                firmware nadajnika i odbiornika (ESP-IDF)
demo_visualiser/        opcjonalne demo w Pythonie (tkinter)
docs/ARCHITEKTURA.md    opis architektury części analizującej
```

Testy (jednostkowe, regresji na nagraniach wzorcowych, ścieżka na żywo, panel, end-to-end):

```bash
cargo test --workspace
```

Stan na 2026-12-02: **131 testów, wszystkie przechodzą**. Nagrania wzorcowe w `tests/data/` pilnują, żeby zmiana kodu nie zmieniła progów ani decyzji detektora; nie zmieniaj ich, chyba że zespół zdecyduje o zmianie zachowania.

---

## 9. Fair play

- Tempo pakietów jest niskie (10 na sekundę), bo wszystkie zespoły dzielą pasmo 2,4 GHz.
- Kanał Wi-Fi wybraliśmy jako najmniej obciążony; zmienia się go w `esp-idf/wspolne.h`.
- Nie uruchamiamy hotspotów ani dodatkowych punktów dostępowych; używamy wyłącznie własnych płytek ESP32.
- Laptopy i telefony łączymy z siecią w paśmie 5 GHz.
- Płytek nie przesuwamy w trakcie pomiarów.
