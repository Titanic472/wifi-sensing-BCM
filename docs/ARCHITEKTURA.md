# Architektura części analizującej (Python)

Dokument opisuje docelową strukturę kodu na komputerze, który czyta dane CSI z odbiornika ESP32, oraz plan przejścia do niej z obecnego stanu.

## Decyzje

| Temat | Decyzja |
|---|---|
| Nazwy w kodzie | Identyfikatory (moduły, klasy, funkcje) po angielsku. Komentarze, komunikaty w konsoli i dokumentacja po polsku. |
| Wartości stanów i etykiet | Bez zmian: `PUSTO`, `OBECNOSC_RUCH`, `OBECNOSC_BEZ_RUCHU`. Są zapisane w nagraniach, więc stare nagrania dalej działają. |
| Format nagrań | `.tsv` w wersji 1 musi dać się odczytać zawsze. Nowe typy wpisów można dodawać, ale nie wolno zmieniać znaczenia istniejących. |
| Punkt wejścia | `python -m wifi_sensing <monitor, evaluate, experiment, simulate>`. Skrypty `analiza_danych.py` i `ocena_nagrania.py` zostają jako cienkie nakładki. |
| Konfiguracja | Pliki TOML w `configs/`. Czyta je `tomllib` (biblioteka standardowa Pythona 3.11+), a na starszym Pythonie `tomli` (MIT). |
| Testy | `pytest` (MIT). Testy regresji na nagraniach wzorcowych w `tests/data/`. |

## Co utrudniało rozbudowę

- `WiFiSensingLab` robił wszystko: obsługiwał port, parsowanie, nagrywanie, detektor, alarmy i zapis JSON, a w tym samym pliku było jeszcze GUI.
- Zgodność trybu na żywo z odtwarzaniem trzymała się na ręcznym locku i ręcznym przekazywaniu czasu.
- Przetwarzanie wstępne (maska podnośnych, normalizacja AGC) siedziało wewnątrz detektora obecności. Inny detektor nie mógł go użyć ponownie i nie dało się go podmienić przy porównaniach.
- `ocena_nagrania.py` powielał pętlę przetwarzania z `analiza_danych.py`.
- Nazewnictwo było mieszane, PL i EN.

## Zasady

1. **Jedna ścieżka danych** dla trybu na żywo, nagrania i symulatora. Wymienne jest tylko źródło.
2. **Czas pochodzi wyłącznie z ramki.** Logika nigdy nie czyta zegara, więc odtworzenie jest deterministyczne z konstrukcji.
3. **Logika nie robi I/O.** Filtry i detektory nie wypisują, nie zapisują plików i nie wysyłają alarmów. Zwracają zdarzenia.
4. **Jeden wątek przetwarzania.** GUI tylko czyta migawki stanu i wysyła komendy (kalibracja, etykieta) przez kolejkę. Komendy trafiają do nagrania, więc odtworzenie widzi je w tej samej kolejności.
5. **Konfiguracja jest w pliku** i zapisuje się w nagraniu oraz w wynikach. Każdą liczbę z README da się odtworzyć.
6. **Nowa funkcja to nowy plik plus wpis w rejestrze lub konfiguracji**, a nie edycja środka aplikacji.

## Przepływ danych

```
  Źródło:  port szeregowy │ nagranie (.tsv) │ symulator
     │  Entry(time, kind, payload)  ← surowe linie, etykiety, komendy
     ├────────► nagrywanie (tylko na żywo)
     ▼
  Parser formatu   ("CSI,…" naszego firmware; w przyszłości CSI_DATA, linie STAT)
     │  Frame(time, source, amplitudes, …)
     ▼
  Filtry (łańcuch z konfiguracji): maska podnośnych → normalizacja AGC → …
     ▼
  Detektory (równolegle): obecność │ upadek │ …
     │  Event(time, sender, kind, data)
     ▼
  Szyna zdarzeń ──► konsola │ pliki JSON │ alarm │ znaczniki w nagraniu │ GUI │ ocena
```

Całością steruje `Pipeline`. **Kalibracją zarządza potok, a nie detektor.** Po komendzie kalibracji potok zbiera ramki z pustego pokoju, kalibruje kolejno filtry, a potem detektory. Wynik zapisuje jako jeden plik z sekcją dla każdego elementu.

## Struktura katalogów

```
wifi_sensing/
  model.py           Entry, Frame, Event, komendy (StartCalibration, SetLabel, LoadCalibration),
                     Observation, CalibrationContext, State (Enum)
  config.py          dataclassy konfiguracji, wczytanie TOML, konfiguracja z metadanych nagrania,
                     budowa elementów z rejestru
  formats.py         parser linii CSI, zapis i odczyt nagrań, plik kalibracji (wersja 1 i 2)
  simulator.py       syntetyczny generator CSI (demo i testy)
  sources.py         SerialSource, RecordingSource, SimulatorSource
  filters.py         interfejs Filter, SubcarrierMask, AgcNormalization, rejestr
  detectors/
    base.py          interfejs Detector, rejestr
    presence.py      wykrywanie obecności
    fall.py          wykrywanie upadków (domyślnie wyłączone)
  events.py          EventBus i odbiorcy: konsola, pliki JSON, alarm, znaczniki w nagraniu,
                     zapis kalibracji, Trace (zapis przebiegu do oceny)
  pipeline.py        źródło → parser → filtry → detektory → szyna, kolejka komend, kalibracja,
                     migawki dla GUI
  app.py             składanie całości: Monitor (na żywo), run_monitor, replay_recording
  evaluation/
    metrics.py       dokładność, fałszywe alarmy, opóźnienia, macierz pomyłek
    report.py        wydruk i JSON
    plots.py         wykresy oceny
    experiments.py   przegląd parametrów → tabela do README
  gui.py             wykresy na żywo (matplotlib)
  cli.py, __main__.py
configs/default.toml
tests/
  data/              nagrania wzorcowe i oczekiwane wyniki
analiza_danych.py, ocena_nagrania.py   cienkie nakładki
```

Moduły zostają płaskie. Moduł dzielimy na podpakiet dopiero wtedy, gdy przekroczy około 300 linii albo pojawi się druga implementacja.

Zmiany względem pierwszego planu (faza 1):

- **`simulator.py`**: generator służy i testom, i poleceniu `simulate`, więc jest w pakiecie. `tests/synthetic.py` tylko go reeksportuje.
- **`app.py`**: decyzje „co podłączyć” (odbiorcy zdarzeń, nagrywanie, wątek, GUI albo tryb bez okna) są osobno od `pipeline.py`, który tylko przetwarza, i od `cli.py`, który tylko czyta opcje. Dzięki temu testy i ocena używają tego samego składania bez `argparse`.
- **`Trace` w `events.py`**: to zwykły odbiorca szyny i obserwator ramek. Zbiera obserwację po każdej ramce CSI oraz zmiany etykiet, zmiany stanu i przedziały kalibracji. Ocena (faza 2A) liczy metryki z tych danych.

## Jak będą wyglądać typowe rozszerzenia

| Rozszerzenie | Co trzeba zrobić |
|---|---|
| Nowy detektor (drzwi, liczenie osób) | plik w `detectors/`, wpis w rejestrze, sekcja w TOML |
| Nowy filtr do porównań | klasa w `filters.py`, potem `experiment` daje tabelę porównawczą |
| Ochrona przed spoofingiem | detektor czytający RSSI i linie `STAT` odbiornika (stosunek ramek od nadajnika do wszystkich ramek) |
| Drugi odbiornik | drugie źródło z własnym `source`, detektor dla każdego źródła albo detektor fuzji |
| Powiadomienia (Telegram, dashboard) | nowy odbiorca szyny zdarzeń, logika bez zmian |
| Ocena nowego detektora | etykiety z przestrzenią nazw, np. `obecnosc=RUCH`, `drzwi=OTWARTE` |

## Czego teraz nie robić

Bez `asyncio`, bazy danych, frameworka webowego, wtyczek przez entry points i frameworków ML, dopóki nie są potrzebne.

## Plan migracji

Pracę wykonują podagenci Claude Code na gałęzi `refaktor-architektura`. Po każdej fazie testy regresji i przegląd zmian, potem commit. Model dobrany do trudności zadania.

| Faza | Zakres | Model | Pliki |
|---|---|---|---|
| 0 | Siatka bezpieczeństwa: nagrania wzorcowe z symulatora przepuszczone przez obecny kod, oczekiwane wyniki, testy `pytest`, `.venv` | Sonnet | `tests/`, `requirements-dev.txt` |
| 1 | Rdzeń: model, formaty, źródła z symulatorem, filtry, interfejs i port detektora obecności, szyna zdarzeń, potok z kolejką komend, konfiguracja, CLI `monitor`/`simulate`, GUI, nakładka `analiza_danych.py` | Opus (projekt interfejsów i determinizm) | `wifi_sensing/` (bez `evaluation/` i `detectors/fall.py`) |
| 2A | Ocena na wspólnym potoku, eksperymenty, CLI `evaluate`/`experiment`, nakładka `ocena_nagrania.py` | Sonnet | `wifi_sensing/evaluation/`, `cli.py`, `ocena_nagrania.py` |
| 2B | Port detekcji upadków na nowy interfejs (domyślnie wyłączony), poprawki znanych wad | Sonnet | `wifi_sensing/detectors/fall.py`, rejestr, `configs/default.toml` |
| 3 | Dokumentacja: README (użycie, struktura, zależności z licencjami), status w tym pliku | Haiku | `README.md`, `docs/ARCHITEKTURA.md` |

Fazy 2A i 2B idą równolegle, bo dotykają rozłącznych plików.

**Reguła nagrań wzorcowych:** faz 1–3 nie wolno regenerować oczekiwanych wyników w `tests/data/`. Jeśli refaktor zmienia decyzje detektora, trzeba to zgłosić i uzasadnić, a nie poprawiać wzorzec.

**Nie ruszać:** `kosz/` (nieużywane pliki), firmware w `nadajnik/` i `odbiornik/`.

**Do zrobienia na prawdziwym sprzęcie:** dodać do `tests/data/` krótkie prawdziwe nagrania (pusty pokój, wejście i wyjście, stanie bez ruchu). Nagrania syntetyczne sprawdzają tylko, czy refaktor nie zmienił zachowania, a nie czy detektor działa w realnym pokoju.

## Status

- [x] Faza 0
- [x] Faza 1
- [x] Faza 2A
- [x] Faza 2B
- [ ] Faza 3
