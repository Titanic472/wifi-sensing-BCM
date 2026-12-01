# Zadanie: nowy frontend „liquid glass” dla wifi-sensing-BCM (backend NIETYKALNY)

## Cel
Wydziel frontend od backendu. Zastąp okno wykresów matplotlib (`wifi_sensing/gui.py`) nowym panelem
webowym: szybkim (płynne 60 fps), responsywnym (od telefonu 360 px do 4K) i w stylu **liquid glass**
(ciemny motyw, kolorowe tło reagujące na stan, szklane panele). Stary panel jest wolny, bo co 100 ms
czyści i od nowa rysuje oba wykresy (`ax.clear()`, `imshow`, `tight_layout`).

## Twarde zasady (nie negocjować)
1. **NIE DOTYKAJ BACKENDU.** Żadnych zmian (edycji, przenosin, formatowania, usuwania) w:
   `wifi_sensing/**` (także `gui.py`, `app.py`, `cli.py`), `tests/**`, `configs/**`, `pytest.ini`,
   `requirements*.txt`, `esp-idf/**`, `kosz/**`. Backend zostaje tak samo nieczytelny jak teraz:
   nie refaktoruj go, nie „poprawiaj” i nie dopisuj komentarzy.
2. **Nie ruszaj** `phone_torch.py`, `torch.html`, `demo_visualiser/`.
3. Backend używasz wyłącznie jako biblioteki: importy i publiczne API. **Zero monkeypatchingu**.
4. Zero nowych zależności: ani pip, ani npm, ani CDN. Python stdlib + to, co już jest w requirements.txt.
   Frontend: czysty HTML/CSS/JS (moduły ES), bez kroku budowania, bez frameworków i bez bibliotek wykresów.
   Wszystko działa offline (żadnych zewnętrznych fontów ani skryptów).
5. Stare polecenia `python -m wifi_sensing ...` (z oknem matplotlib) muszą działać dalej bez zmian.
6. Jeśli coś jest niejasne albo wymaga decyzji spoza tej specyfikacji, **zapytaj mnie**, zamiast zgadywać.

## Struktura (nowy katalog obok backendu)
frontend/
  __init__.py
  __main__.py        python -m frontend
  cli.py             parser + składanie (Monitor + bridge + serwer)
  bridge.py          zbiera dane z potoku (obserwator ramek, odbiorca szyny, migawka) -> wiadomości JSON
  server.py          ThreadingHTTPServer: pliki statyczne, SSE, komendy POST
  static/
    index.html
    css/app.css      motyw liquid glass
    js/app.js        start, SSE, stan, klawisze
    js/chart.js      wykres ruch/odchylenie (canvas)
    js/spectrogram.js  przewijany spektrogram (canvas, ImageData)
    js/log.js        log zdarzeń
  tests/             testy pytest frontendu (bez okna)

## Warstwa pośrednia (Python, `frontend/`) — co reużyć z backendu
- Parser CLI: buduj własne podpolecenia `monitor` i `simulate` z helperów backendu:
  `wifi_sensing.cli.add_serial_arguments`, `add_simulator_arguments`, `add_common_arguments`,
  `config_from_args`, `COMMON_OVERRIDES`, `SERIAL_OVERRIDES`, `SIMULATOR_OVERRIDES`, `force_utf8`,
  `wifi_sensing.config.ConfigError`/`set_path`, `wifi_sensing.simulator.parse_scenario`.
  Dodaj tylko `--http-host` (domyślnie `127.0.0.1`), `--http-port` (domyślnie 8080) i `--no-browser`.
  Opcja `--no-gui` (z `add_common_arguments`) w tym launcherze znaczy to samo co `--no-browser`.
- Źródła: zbuduj je tak jak `run_monitor_command` / `run_simulate_command` w `wifi_sensing/cli.py`
  (`SerialSource`, `SimulatorSource`, `list_serial_ports`, `SourceError` z `wifi_sensing.sources`),
  bez wywoływania `run_monitor`, bo ten otwiera matplotlib.
- Składanie: odtwórz przebieg `wifi_sensing.app.run_monitor` publicznym API:
  `Monitor(cfg, source, keep_snapshots=True)`, potem `start_recording(recording_path(...))`, gdy jest
  `--record`, potem `load_calibration` albo `start_calibration`, `start()`, a w `finally` `stop()`.
  Koniec: Ctrl+C, koniec źródła albo `--duration`.
- Dane:
  - `monitor.pipeline.add_observer(bridge.observe)`: po każdej ramce CSI dostajesz `Observation`
    (`frame.time`, `frame.amplitudes` (surowe, te same co w gui.py), `detectors["presence"]`
    z `state`/`motion_score`/`deviation_score`, `label`, `calibrating`). Wywoływane z wątku
    przetwarzania, więc tylko O(1): dopisanie do `deque(maxlen=…)` z numerem sekwencyjnym.
    Żadnego I/O ani JSON-a w tym wątku.
  - `monitor.pipeline.bus.subscribe(bridge.on_event)`: zdarzenia do logu (`state_change`, alarm wg
    `wifi_sensing.events.is_alarm`, `calibration_started/finished/failed`, `serial_lag`, `label`,
    `parse_error`, `device_log`). Kopiuj `event.data` płytko; serializuj z `default=str`
    (ścieżki, typy numpy).
  - `pipeline.snapshot` (czytany przez nadawcę, nie w wątku przetwarzania): `calibrated`, `recording`,
    `label`, `last_rssi`, `n_frames`. Postęp kalibracji licz funkcją
    `wifi_sensing.gui.calibration_progress(snap, pipeline.clock())` (reużycie; gui.py importuje
    matplotlib dopiero w `run_gui`). Czas zawsze z backendu (symulator przy `--speed` ma swój czas),
    nigdy z zegara przeglądarki.
  - Komendy: `POST /api/key {"key": "k"|"0"|"1"|"2"}` wywołuje `wifi_sensing.gui.handle_key(pipeline, key)`.
    Ta sama semantyka co klawisze w starym oknie: k = kalibracja, 0 = PUSTO, 1 = OBECNOSC_RUCH,
    2 = OBECNOSC_BEZ_RUCHU (`wifi_sensing.model.LABEL_KEYS`). Komendy idą przez kolejkę potoku, więc
    trafiają do nagrania.
- Serwer (`http.server.ThreadingHTTPServer`, jak w phone_torch.py): `GET /` i `/static/*` (poprawne MIME),
  `GET /stream` (SSE), `POST /api/key`. Domyślnie tylko `127.0.0.1`.
- Wydajność transmisji: jeden wątek nadawcy, ok. 15 Hz, wysyła tylko wtedy, gdy coś się zmieniło.
  JSON kodowany **raz na tick** dla wszystkich klientów. Wiadomości **przyrostowe**: nowe ramki od
  ostatniego numeru (czas, ruch, odchylenie, stan, amplitudy zaokrąglone/skwantowane) plus stan,
  telemetria i nowe zdarzenia. Nowy klient dostaje najpierw `init` z ostatnimi ~30 s historii. Kolejka
  per klient ma ograniczony rozmiar i przy wolnym kliencie gubi najstarsze, więc wolny telefon nie
  blokuje reszty. Keepalive co 15 s. Klient po zerwaniu sam się łączy i dostaje nowy `init`.
- Telemetria: pakiety/s (z czasów ramek w ostatnich ~2 s), RSSI, licznik ramek, ostatnie opóźnienie
  odbioru (`serial_lag`), czy trwa nagrywanie i z jaką etykietą.

## Frontend (static/) — funkcje
Parytet z gui.py plus dodatki:
1. **Stan** (duży, czytelny z drugiego końca pokoju): PUSTO / RUCH / BEZ RUCHU, oraz osobne widoki
   „Kalibracja: opuść pomieszczenie (start za N s)”, „Kalibracja: pomiar pustego pokoju (zostało N s)”
   z paskiem postępu i „Brak kalibracji — naciśnij K”. Wskaźnik REC z bieżącą etykietą.
2. **Wykres** ruchu i odchylenia od pustego pokoju w jednostkach progu, linia progu = 1.0,
   oś X: ostatnie ~30–40 s (0 = teraz), oś Y od 0 z płynnym auto-zakresem (min. 1.5, bez skakania).
   Pod wykresem cienki pasek stanu w czasie (kolory stanów).
3. **Spektrogram** CSI (podnośna × czas), przewijany, ~30 s, budowany w przeglądarce z ramek
   przyrostowych. Rysowanie: przesunięcie bufora i domalowanie tylko nowych kolumn (ImageData),
   gotowa tablica LUT kolorów (viridis albo pasująca do motywu), płynnie adaptowana normalizacja
   (bez migotania). Ramki o innej długości niż bieżąca pomijaj, a przy zmianie długości wyczyść bufor
   (jak gui.py).
4. **Sterowanie**: przycisk „Kalibruj” (K) i przełącznik segmentowy etykiety prawdziwego stanu
   (0/1/2) z podświetleniem bieżącej etykiety. Te same klawisze działają w przeglądarce.
5. **Telemetria**: RSSI, pakiety/s, ramki, opóźnienie odbioru, status połączenia SSE.
6. **Log zdarzeń**: najnowsze na górze, ograniczony (np. 200 pozycji), godzina z czasu zdarzenia,
   wyróżnione alarmy (PUSTO → obecność) i ostrzeżenia o opóźnieniu.
Język UI: polski (z polskimi znakami).

## Styl liquid glass (ciemny + kolorowe tło)
- Tło: ciemne (prawie czarne, granat/fiolet), na nim duże, rozmyte plamy koloru (radial-gradient).
  Barwa wiodąca zależy od stanu: PUSTO zielony/morski, RUCH czerwony/różowy, BEZ RUCHU bursztyn,
  kalibracja niebieski, brak kalibracji szaro-fioletowy. Zmiana stanu to płynne przenikanie (~600 ms)
  przez `opacity` gotowych warstw, nie animowanie wartości gradientu (to wymusza repaint).
- Szkło: półprzezroczyste wypełnienie (ok. rgba(255,255,255,.06–.12)),
  `backdrop-filter: blur(~24px) saturate(~180%)` (+ prefiks `-webkit-`), duże zaokrąglenia (20–28 px),
  1 px obramowanie z gradientem (refleks światła u góry), wewnętrzny cień (`inset`) dla głębi,
  delikatny połysk przy hover/press na przyciskach. Refrakcja przez SVG `feDisplacementMap` tylko jako
  opcjonalne ulepszenie i tylko jeśli nie psuje płynności.
- Typografia: stos systemowy (`system-ui, -apple-system, "SF Pro Display", "Segoe UI", Roboto, …`),
  cyfry `font-variant-numeric: tabular-nums`.
- Responsywność: desktop to siatka (karta stanu + wykres + spektrogram w kolumnie głównej; sterowanie,
  telemetria i log w kolumnie bocznej). Poniżej ~900 px jedna kolumna, a sterowanie w przyklejonym
  dolnym pasku. Canvasy skalowane do `devicePixelRatio` i przez `ResizeObserver`.
- Dostępność: kontrast tekstu ≥ 4.5:1 mimo szkła, widoczny focus, `aria-live` dla stanu,
  `prefers-reduced-motion` (bez animacji tła), `prefers-reduced-transparency` (pełne, nieprzezroczyste
  panele zamiast rozmycia).

## Budżet wydajności (kryteria „szybki”)
- 60 fps; rysowanie w jednej pętli `requestAnimationFrame`, tylko gdy przyszły nowe dane.
  Bez `innerHTML` w pętli, bez odczytów layoutu w pętli, animacje tylko przez `transform`/`opacity`.
- Elementów z `backdrop-filter` najwyżej ~6; nie kładź szkła z blurem nad canvasem przerysowywanym
  co klatkę. Tło animowane bardzo wolno albo wcale (poza przejściami stanu).
- Statyczne pliki razem < 100 KB, pierwsze wyrenderowanie < 300 ms na localhost,
  wiadomość SSE przy 10 pakietach/s rzędu kilku KB.
- Zero błędów w konsoli; po 10 min działania pamięć stabilna (wszystkie bufory ograniczone).

## Testy (nowe, tylko w `frontend/tests/`)
- bridge: przyrostowe wiadomości (numery sekwencyjne, brak duplikatów i dziur), `init` dla nowego
  klienta, serializacja zdarzeń z nietypowymi danymi.
- server: start na porcie 0, `GET /` zwraca HTML, `POST /api/key` woła komendy (FakePipeline jak w
  `tests/test_gui.py`), nieznany klawisz lub zły JSON daje 400, pierwsza wiadomość `/stream` to `init`.
- end-to-end: `SimulatorSource(..., speed=0, duration_s=…)` + Monitor + bridge: dochodzą ramki
  i zmiany stanu zgodne ze scenariuszem.

## Dokumentacja
Dopisz w README.md krótką sekcję „Panel webowy (frontend)”: jak uruchomić, opcje `--http-*`,
`--no-browser`, klawisze. Pozostałych sekcji README nie zmieniaj.

## Weryfikacja (wykonaj i pokaż wyniki)
1. Zamrożone pliki bez zmian: `git status --porcelain` i `git diff --stat` nie pokazują nic poza
   `frontend/`, `README.md` i `PROMPT_FRONTEND.md`; sumy sha256 zamrożonych plików są identyczne
   jak przed startem.
2. `python -m pytest -q -m "not slow"`: istniejące testy przechodzą bez zmian.
3. `python -m pytest -q frontend/tests`: nowe testy przechodzą.
4. `python -m frontend simulate --speed 5`: w przeglądarce widać odliczanie kalibracji, potem stany
   zgodne ze scenariuszem symulatora, wykres, spektrogram, log i telemetrię. Działają przyciski
   i klawisze K/0/1/2 (widać je w logu i w konsoli backendu).
5. Obciążenie: `python -m frontend simulate --rate 100 --speed 5`: płynnie, bez długich zadań
   (DevTools → Performance), CPU przeglądarki rozsądne.
6. Widok mobilny (DevTools, 375 px) i `prefers-reduced-transparency`/`prefers-reduced-motion`.
7. `python -m wifi_sensing simulate --no-gui --speed 10 --duration 30`: stary backend działa jak dawniej.
