# Architektura części analizującej (Rust)

Dokument opisuje strukturę kodu na komputerze, który czyta dane CSI z odbiornika ESP32 (firmware w `esp-idf/`). Backend był wcześniej napisany w Pythonie; wersja Rust zachowuje te same formaty plików, zasady i zachowanie detektora.

## Decyzje

| Temat | Decyzja |
| --- | --- |
| Język | Rust (workspace Cargo). Jeden program `wifi-sensing`. |
| Nazwy w kodzie | Identyfikatory (moduły, typy, funkcje) po angielsku. Komentarze, komunikaty w konsoli i dokumentacja po polsku. |
| Wartości stanów i etykiet | `PUSTO`, `OBECNOSC_RUCH`, `OBECNOSC_BEZ_RUCHU`. Są zapisane w nagraniach, więc nie wolno ich zmieniać. |
| Format nagrań | `.tsv` w wersji 1 musi dać się odczytać zawsze (także nagrania z wersji Python). Nowe typy wpisów można dodawać, ale nie wolno zmieniać znaczenia istniejących. |
| Plik kalibracji | JSON, `format = "wifi-sensing-kalibracja"`, `version = 3` (zgodny z wersją Python). |
| Punkt wejścia | `wifi-sensing <monitor, simulate, evaluate, experiment, torch>`. |
| Konfiguracja | Pliki TOML w `configs/` (crate `toml`). |
| Numeryka | Sumy, średnie, mediana, percentyl i odchylenie liczone jak w numpy (`crates/wifi-sensing/src/numeric.rs`), żeby nagrania wzorcowe dawały te same progi i decyzje. |
| Testy | `cargo test --workspace`. Testy regresji na nagraniach wzorcowych w `tests/data/`. |

## Zasady

1. **Jedna ścieżka danych** dla trybu na żywo, nagrania i symulatora. Wymienne jest tylko źródło (trait `Source`).
2. **Czas pochodzi wyłącznie z ramki.** Logika nigdy nie czyta zegara, więc odtworzenie jest deterministyczne z konstrukcji. Czas wpisu jest zaokrąglany do mikrosekund (`formats::round6`) tak samo jak w pliku nagrania.
3. **Logika nie robi I/O.** Filtry i detektory nie wypisują, nie zapisują plików i nie wysyłają alarmów. Zwracają zdarzenia (`Event`).
4. **Jeden wątek przetwarzania.** Panel tylko czyta migawki stanu (`PipelineHandle::snapshot`) i wysyła komendy (kalibracja, etykieta) przez kolejkę. Komendy trafiają do nagrania, więc odtworzenie widzi je w tej samej kolejności.
5. **Konfiguracja jest w pliku** i zapisuje się w nagraniu oraz w wynikach. Każdą liczbę z README da się odtworzyć.
6. **Nowa funkcja to nowy plik plus wpis w rejestrze lub konfiguracji**, a nie edycja środka aplikacji.

## Przepływ danych

```text
  Źródło:  port szeregowy │ nagranie (.tsv) │ symulator          (trait Source)
     │  Entry(time, kind, payload)  ← surowe linie, etykiety, komendy
     ├────────► nagrywanie (tylko na żywo)
     ▼
  Parser formatu   ("CSI,…" naszego firmware)
     │  Frame(time, source, amplitudes, …)
     ▼
  Filtry (łańcuch z konfiguracji): maska podnośnych → normalizacja AGC (osobno w każdym polu LTF) → …
     ▼
  Detektory: obecność │ …
     │  Event(time, sender, EventData)
     ▼
  Szyna zdarzeń ──► konsola │ pliki JSON │ alarm │ znaczniki w nagraniu │ panel (most) │ ocena (Trace)
  Obserwatorzy ramek ──► panel (most) │ latarka telefonu (TorchSync) │ ocena (Trace)
```

Całością steruje `Pipeline`. **Kalibracją zarządza potok, a nie detektor.** Po komendzie kalibracji potok zbiera ramki z pustego pokoju, kalibruje kolejno filtry, a potem detektory. Wynik zapisuje jako jeden plik z sekcją dla każdego elementu. Plik ma numer wersji (`formats::CALIBRATION_VERSION`); kalibracja z inną wersją jest odrzucana.

Potok pilnuje też opóźnienia odbioru (`ReceiveLag` w `pipeline.rs`): porównuje czas komputera z czasem ESP32 w każdej ramce i wysyła zdarzenie `serial_lag`, gdy program nie nadąża czytać portu. Ocena podaje największe opóźnienie w nagraniu (`max_lag_s`).

Panel: potok działa we własnym wątku (`Monitor`), a serwery HTTP (panel i latarka) w środowisku `tokio`. Most (`wifi-panel/src/bridge.rs`) tylko dopisuje ramki i zdarzenia do ograniczonych buforów; wątek nadawcy co ok. 1/15 s buduje przyrost, koduje JSON raz i rozsyła go przez Server-Sent Events (`/stream`). Wolny klient zamiast zaległości dostaje świeże `init`. Komendy przychodzą przez `POST /api/key`.

## Struktura katalogów

```text
Cargo.toml                 workspace
crates/
  wifi-sensing/            biblioteka (dawny pakiet wifi_sensing)
    src/
      lib.rs               moduły, typ Log
      model.rs             Entry, Frame, Event/EventData, Command, Observation, Snapshot, State
      config.rs            konfiguracja, wczytanie TOML, konfiguracja z metadanych nagrania, budowa elementów
      formats.rs           parser linii CSI, zapis i odczyt nagrań, plik kalibracji (z wersją)
      sources.rs           trait Source, SerialSource, RecordingSource, SimulatorSource
      simulator.rs         syntetyczny generator CSI (demo i testy)
      numeric.rs           obliczenia zgodne z numpy
      filters.rs           trait Filter, SubcarrierMask, AgcNormalization, rejestr
      detectors/           trait Detector, rejestr, presence.rs (wykrywanie obecności)
      pipeline.rs          źródło → parser → filtry → detektory → szyna, kolejka komend, kalibracja,
                           opóźnienie odbioru, migawki, PipelineHandle
      events.rs            EventBus i odbiorcy: konsola, pliki JSON, alarm, znaczniki w nagraniu,
                           zapis kalibracji, Trace (zapis przebiegu do oceny)
      app.rs               składanie całości: Monitor (na żywo), run_monitor (konsola), replay_recording
    tests/                 testy regresji na tests/data i testy ścieżki na żywo
  wifi-eval/               ocena i eksperymenty (replay, metrics, report, plots (SVG), experiments, commands)
  wifi-panel/              panel webowy: bridge (most), server (HTTP + SSE), torch (latarka), torch_sync, run_panel
  wifi-cli/                program wifi-sensing (clap)
frontend/static/           panel: HTML/CSS/JS bez budowania (wbudowany w program w wersji --release)
torch.html                 strona latarki dla telefonu
configs/default.toml
tests/data/                nagrania wzorcowe i oczekiwane wyniki
esp-idf/                   firmware nadajnika i odbiornika
```

- **`simulator.rs`**: generator służy i testom, i poleceniu `simulate`. Używa innego generatora liczb losowych niż numpy, więc dane nie są identyczne z wersją Python; nagrania wzorcowe są zapisanymi plikami, więc testów to nie dotyczy.
- **`app.rs`**: decyzje „co podłączyć” (odbiorcy zdarzeń, nagrywanie, wątek, panel albo tryb bez okna) są osobno od `pipeline.rs`, który tylko przetwarza, i od `wifi-cli`, który tylko czyta opcje.
- **`Trace` w `events.rs`**: zwykły odbiorca szyny i obserwator ramek. Zbiera obserwację po każdej ramce CSI oraz zmiany etykiet, zmiany stanu i przedziały kalibracji. Ocena liczy metryki z tych danych.

## Jak będą wyglądać typowe rozszerzenia

| Rozszerzenie | Co trzeba zrobić |
| --- | --- |
| Nowy detektor (drzwi, liczenie osób) | plik w `detectors/`, wpis w rejestrze, sekcja w TOML |
| Nowy filtr do porównań | typ w `filters.rs`, wpis w rejestrze, potem `experiment` daje tabelę porównawczą |
| Ochrona przed spoofingiem | detektor czytający RSSI i linie `STAT` odbiornika (stosunek ramek od nadajnika do wszystkich ramek) |
| Drugi odbiornik | drugie źródło z własnym `source_id`, detektor dla każdego źródła albo detektor fuzji |
| Powiadomienia (Telegram, dashboard) | nowy odbiorca szyny zdarzeń, logika bez zmian |
| Ocena nowego detektora | etykiety z przestrzenią nazw, np. `obecnosc=RUCH`, `drzwi=OTWARTE` |

## Znane ograniczenia i otwarte decyzje

- **Linie CSI.** Linia z nieparzystą liczbą wartości po cichu traci ostatnią wartość, a obcięte linie dają krótkie wektory. Odrzuca je dopiero filtr maski podnośnych (sprawdzenie długości). Naprawa zmienia wyniki w `tests/data/`, więc to decyzja zespołu.
- **Przejście BEZ_RUCHU → PUSTO.** Z cechą MAD na symulatorze przejście jest bezpośrednie; na prawdziwych danych tego jeszcze nie sprawdzono.
- **Tempo pakietów z czasu komputera.** Długość okna w pakietach wynika z tempa zmierzonego w kalibracji według czasu komputera. Gdy program nie nadąża, tempo wychodzi zaniżone, a okno za krótkie.
- **Dryf profilu pustego pokoju.** Profil nie adaptuje się w czasie (temperatura, przestawione meble, drzwi). Ponowną kalibrację wykonuje się ręcznie klawiszem `k` w panelu.
- **Progi.** Progi odchyleń liczone są na tych samych danych, z których powstał profil, więc mogą być zaniżone.
- **Ocena.** Ocena obecności jest na stałe związana z detektorem obecności. Inne detektory potrzebują własnych metryk i etykiet.
- **Nagrania wzorcowe.** Pliki w `tests/data/` są syntetyczne (wygenerowane wersją Python, której generator nie istnieje już w repozytorium). Sprawdzają, czy zmiana w kodzie nie zmieniła zachowania, a nie czy detektor działa w realnym pokoju. Trzeba dodać krótkie prawdziwe nagrania (pusty pokój, wejście i wyjście, stanie bez ruchu).
