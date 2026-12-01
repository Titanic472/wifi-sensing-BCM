# Architektura części analizującej (Python)

Dokument opisuje strukturę kodu na komputerze, który czyta dane CSI z odbiornika ESP32 (firmware w `esp-idf/`).

## Decyzje

| Temat | Decyzja |
| --- | --- |
| Nazwy w kodzie | Identyfikatory (moduły, klasy, funkcje) po angielsku. Komentarze, komunikaty w konsoli i dokumentacja po polsku. |
| Wartości stanów i etykiet | `PUSTO`, `OBECNOSC_RUCH`, `OBECNOSC_BEZ_RUCHU`. Są zapisane w nagraniach, więc nie wolno ich zmieniać. |
| Format nagrań | `.tsv` w wersji 1 musi dać się odczytać zawsze. Nowe typy wpisów można dodawać, ale nie wolno zmieniać znaczenia istniejących. |
| Punkt wejścia | `python -m wifi_sensing <monitor, evaluate, experiment, simulate>`. |
| Konfiguracja | Pliki TOML w `configs/`. Czyta je `tomllib` (biblioteka standardowa Pythona 3.11+), a na starszym Pythonie `tomli` (MIT). |
| Testy | `pytest` (MIT). Testy regresji na nagraniach wzorcowych w `tests/data/`. |

## Zasady

1. **Jedna ścieżka danych** dla trybu na żywo, nagrania i symulatora. Wymienne jest tylko źródło.
2. **Czas pochodzi wyłącznie z ramki.** Logika nigdy nie czyta zegara, więc odtworzenie jest deterministyczne z konstrukcji.
3. **Logika nie robi I/O.** Filtry i detektory nie wypisują, nie zapisują plików i nie wysyłają alarmów. Zwracają zdarzenia.
4. **Jeden wątek przetwarzania.** GUI tylko czyta migawki stanu i wysyła komendy (kalibracja, etykieta) przez kolejkę. Komendy trafiają do nagrania, więc odtworzenie widzi je w tej samej kolejności.
5. **Konfiguracja jest w pliku** i zapisuje się w nagraniu oraz w wynikach. Każdą liczbę z README da się odtworzyć.
6. **Nowa funkcja to nowy plik plus wpis w rejestrze lub konfiguracji**, a nie edycja środka aplikacji.

## Przepływ danych

```text
  Źródło:  port szeregowy │ nagranie (.tsv) │ symulator
     │  Entry(time, kind, payload)  ← surowe linie, etykiety, komendy
     ├────────► nagrywanie (tylko na żywo)
     ▼
  Parser formatu   ("CSI,…" naszego firmware)
     │  Frame(time, source, amplitudes, …)
     ▼
  Filtry (łańcuch z konfiguracji): maska podnośnych → normalizacja AGC (osobno w każdym polu LTF) → …
     ▼
  Detektory: obecność │ …
     │  Event(time, sender, kind, data)
     ▼
  Szyna zdarzeń ──► konsola │ pliki JSON │ alarm │ znaczniki w nagraniu │ GUI │ ocena
```

Całością steruje `Pipeline`. **Kalibracją zarządza potok, a nie detektor.** Po komendzie kalibracji potok zbiera ramki z pustego pokoju, kalibruje kolejno filtry, a potem detektory. Wynik zapisuje jako jeden plik z sekcją dla każdego elementu. Plik ma numer wersji (`formats.CALIBRATION_VERSION`); kalibracja z inną wersją jest odrzucana, bo progi i profile liczone inną normalizacją lub inną cechą nie pasują do detektora.

Potok pilnuje też opóźnienia odbioru (`ReceiveLag` w `pipeline.py`): porównuje czas komputera z czasem ESP32 w każdej ramce i wysyła zdarzenie `serial_lag`, gdy program nie nadąża czytać portu. Ocena podaje największe opóźnienie w nagraniu (`max_lag_s`).

Maska przekazuje dalej w ramce `Frame.blocks`, ile aktywnych podnośnych ma każde pole LTF, a normalizacja dzieli każde pole przez jego własną średnią.

## Struktura katalogów

```text
wifi_sensing/
  __init__.py        wersja pakietu i krótki opis
  __main__.py        punkt wejścia: python -m wifi_sensing
  cli.py             opcje linii poleceń i rejestr poleceń (monitor, simulate, evaluate, experiment)
  app.py             składanie całości: Monitor (na żywo), run_monitor, replay_recording
  model.py           Entry, Frame, Event, komendy (StartCalibration, SetLabel, LoadCalibration),
                     Observation, CalibrationContext, State (Enum)
  config.py          dataclassy konfiguracji, wczytanie TOML, konfiguracja z metadanych nagrania,
                     budowa elementów z rejestru
  formats.py         parser linii CSI, zapis i odczyt nagrań, plik kalibracji (z wersją)
  sources.py         SerialSource, RecordingSource, SimulatorSource
  simulator.py       syntetyczny generator CSI (demo i testy)
  filters.py         interfejs Filter, SubcarrierMask, AgcNormalization, rejestr
  pipeline.py        źródło → parser → filtry → detektory → szyna, kolejka komend, kalibracja,
                     opóźnienie odbioru (ReceiveLag), migawki dla GUI
  events.py          EventBus i odbiorcy: konsola, pliki JSON, alarm, znaczniki w nagraniu,
                     zapis kalibracji, Trace (zapis przebiegu do oceny)
  gui.py             wykresy na żywo (matplotlib)
  detectors/
    __init__.py      import rejestruje wszystkie detektory (DETECTORS)
    base.py          interfejs Detector, rejestr
    presence.py      wykrywanie obecności
  evaluation/
    __init__.py      eksport funkcji oceny
    replay.py        odtworzenie nagrania do oceny: konfiguracja z nagrania, nadpisania, kalibracja
    metrics.py       dokładność, fałszywe alarmy, opóźnienia, macierz pomyłek
    report.py        wydruk i JSON
    plots.py         wykresy oceny
    experiments.py   przegląd parametrów → tabela do README
    commands.py      polecenia evaluate i experiment (opcje i wywołanie)
configs/default.toml
tests/
  data/              nagrania wzorcowe i oczekiwane wyniki
esp-idf/             firmware nadajnika i odbiornika
```

Moduły zostają płaskie. Moduł dzielimy na podpakiet dopiero wtedy, gdy przekroczy około 300 linii albo pojawi się druga implementacja.

- **`simulator.py`**: generator służy i testom, i poleceniu `simulate`, więc jest w pakiecie.
- **`app.py`**: decyzje „co podłączyć” (odbiorcy zdarzeń, nagrywanie, wątek, GUI albo tryb bez okna) są osobno od `pipeline.py`, który tylko przetwarza, i od `cli.py`, który tylko czyta opcje. Dzięki temu testy i ocena używają tego samego składania bez `argparse`.
- **`Trace` w `events.py`**: to zwykły odbiorca szyny i obserwator ramek. Zbiera obserwację po każdej ramce CSI oraz zmiany etykiet, zmiany stanu i przedziały kalibracji. Ocena liczy metryki z tych danych.

## Jak będą wyglądać typowe rozszerzenia

| Rozszerzenie | Co trzeba zrobić |
| --- | --- |
| Nowy detektor (drzwi, liczenie osób) | plik w `detectors/`, wpis w rejestrze, sekcja w TOML |
| Nowy filtr do porównań | klasa w `filters.py`, potem `experiment` daje tabelę porównawczą |
| Ochrona przed spoofingiem | detektor czytający RSSI i linie `STAT` odbiornika (stosunek ramek od nadajnika do wszystkich ramek) |
| Drugi odbiornik | drugie źródło z własnym `source`, detektor dla każdego źródła albo detektor fuzji |
| Powiadomienia (Telegram, dashboard) | nowy odbiorca szyny zdarzeń, logika bez zmian |
| Ocena nowego detektora | etykiety z przestrzenią nazw, np. `obecnosc=RUCH`, `drzwi=OTWARTE` |

## Czego teraz nie robić

Bez `asyncio`, bazy danych, frameworka webowego, wtyczek przez entry points i frameworków ML, dopóki nie są potrzebne.

## Znane ograniczenia i otwarte decyzje

- **Linie CSI.** Linia z nieparzystą liczbą wartości po cichu traci ostatnią wartość, a obcięte linie dają krótkie wektory. Odrzuca je dopiero filtr maski podnośnych (sprawdzenie długości). Naprawa zmienia wyniki w `tests/data/`, więc to decyzja zespołu.
- **Przejście BEZ_RUCHU → PUSTO.** Ze starą cechą ruchu (odchylenie standardowe) detektor pokazywał przez około 1 s `OBECNOSC_RUCH`, bo okno mieszało oba profile. Z cechą MAD na symulatorze przejście jest bezpośrednie; na prawdziwych danych tego jeszcze nie sprawdzono.
- **Tempo pakietów z czasu komputera.** Długość okna w pakietach wynika z tempa zmierzonego w kalibracji według czasu komputera. Gdy program nie nadąża (komunikat `[UWAGA] Program nie nadaza…`), tempo wychodzi zaniżone, a okno za krótkie. Tak było w pierwszych nagraniach z płytek: 5,7 zamiast 10 pakietów/s.
- **Dryf profilu pustego pokoju.** Profil nie adaptuje się w czasie (temperatura, przestawione meble, drzwi). Ponowną kalibrację wykonuje się ręcznie klawiszem `k`.
- **Progi.** Progi odchyleń liczone są na tych samych danych, z których powstał profil, więc mogą być zaniżone.
- **Ocena.** Ocena obecności jest na stałe związana z detektorem obecności. Inne detektory potrzebują własnych metryk i etykiet.
- **Nagrania wzorcowe.** Pliki w `tests/data/` są syntetyczne. Sprawdzają, czy zmiana w kodzie nie zmieniła zachowania, a nie czy detektor działa w realnym pokoju. Trzeba dodać krótkie prawdziwe nagrania (pusty pokój, wejście i wyjście, stanie bez ruchu).
- **Rozmiar modułów.** `pipeline.py` i `events.py` przekraczają wytyczną około 300 linii. Dzielić, gdy urosną.
