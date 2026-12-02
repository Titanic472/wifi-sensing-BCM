# Firmware CSI (ESP-IDF)

Jedyny firmware projektu: `nadajnik/` wysyła pakiety ESP-NOW, `odbiornik/` liczy z nich CSI i wypisuje linie `CSI,...` / `RSSI,...` na port szeregowy, które czyta `wifi-sensing monitor`.

Wymagane ESP-IDF 5.x (zalecane 5.4 lub nowsze), płytki ESP32. ESP-IDF v4.3 z instrukcji organizatorów nie wystarczy: brakuje w nim pól `payload`/`payload_len` w `wifi_csi_info_t`, z których korzysta odbiornik.

```powershell
cd esp-idf\nadajnik
idf.py set-target esp32
idf.py -p COM4 flash monitor

cd ..\odbiornik
idf.py set-target esp32      # pobiera komponent espressif/esp_csi_gain_ctrl
idf.py -p COM3 flash
idf.py -p COM3 monitor --monitor-baud 921600
```

Wspólne ustawienia (kanał, tempo, MAC nadajnika) są w `wspolne.h`. MAC nadajnika jest stały i ustawiany programowo, więc po wymianie płytki nic nie trzeba przepisywać.

## Prędkość portu odbiornika: 921600

Konsola odbiornika działa z prędkością 921600 bodów (`odbiornik/sdkconfig.defaults`), tak jak domyślnie czyta ją program (`[serial] baudrate` w `configs/default.toml`). Linia CSI ma ok. 800–900 znaków, więc przy 115200 bodach 10 pakietów/s zajmowało ok. 70% łącza.

- W ESP-IDF 5.x prędkość konsoli da się ustawić tylko przy „Custom UART” (`CONFIG_ESP_CONSOLE_UART_CUSTOM=y`, UART0, piny 1/3 jak na DevKitC). Przy domyślnej konsoli `CONFIG_ESP_CONSOLE_UART_BAUDRATE` jest ignorowane.
- `sdkconfig.defaults` działa tylko wtedy, gdy powstaje nowy `sdkconfig`. Jeśli odbiornik był już budowany, przed kompilacją usuń `esp-idf/odbiornik/sdkconfig`. Po wgraniu linia `STAT` w monitorze ma być czytelna przy 921600.
- Monitor: `idf.py -p COM3 monitor --monitor-baud 921600`. Komunikaty ROM zaraz po resecie (115200) będą wtedy nieczytelne; to normalne.

## Blokada AGC

**Klasyczne ESP32 (nasze płytki DevKitC) nie obsługuje blokady AGC.** Komponent Espressifu `esp_csi_gain_ctrl` ma dla ESP32 pustą bibliotekę i włącza API tylko na ESP32-S3/C3/C5/C6/C61. Na ESP32 odbiornik kompiluje się bez blokady, a skalę pakietów wyrównuje filtr `agc_normalization` w programie.

Na płytkach S3/C3/C5/C6/C61 (`idf.py set-target esp32s3` itd., w obu projektach usuń wtedy linię `CONFIG_IDF_TARGET` z `sdkconfig.defaults`) odbiornik zbiera wzmocnienie (AGC + FFT) z pierwszych `GAIN_CALIB_PACKETS` pakietów (ok. 5 s), liczy linię bazową i ją wymusza. Przez te kilka sekund po starcie nikt nie powinien stać między płytkami. Wyłączenie blokady: `FORCE_GAIN 0` w `odbiornik/main/main.c`.

Linia `STAT` co 2 s pokazuje:

- `rssi a..b`: zakres RSSI pakietów nadajnika od ostatniego `STAT`,
- tylko na S3/C3/C5/C6/C61: `agc=… (zakres a-b)` (przy działającej blokadzie zakres to jedna wartość) i `blokada=TAK/NIE`,
- `zgubione`: luki w numerach pakietów nadajnika,
- `kolejka_pelna`: pakiety, których port szeregowy nie zdążył wysłać,
- `odrzucone`: pakiety od nadajnika, ale nie HT20 albo odebrane z błędem.
