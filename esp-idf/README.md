# Firmware CSI (ESP-IDF)

Zastępuje szkice Arduino z `nadajnik/` i `odbiornik/`. Format danych na porcie szeregowym (`CSI,...` / `RSSI,...`) się nie zmienia, więc `python -m wifi_sensing monitor` działa bez zmian.

Wymagane ESP-IDF 5.x (zalecane 5.4 lub nowsze), płytki ESP32.

```powershell
cd esp-idf\nadajnik
idf.py set-target esp32
idf.py -p COM4 flash monitor

cd ..\odbiornik
idf.py set-target esp32      # pobiera komponent espressif/esp_csi_gain_ctrl
idf.py -p COM3 flash monitor
```

Wspólne ustawienia (kanał, tempo, MAC nadajnika) są w `wspolne.h`. MAC nadajnika jest stały i ustawiany programowo, więc po wymianie płytki nic nie trzeba przepisywać.

## Blokada AGC

Odbiornik zbiera wzmocnienie (AGC + FFT) z pierwszych `GAIN_CALIB_PACKETS` pakietów (ok. 5 s), liczy linię bazową i ją wymusza. Przez te kilka sekund po starcie nikt nie powinien stać między płytkami. Wyłączenie blokady: `FORCE_GAIN 0` w `odbiornik/main/main.c`.

Linia `STAT` co 2 s pokazuje:

- `agc=… (zakres a-b)`: przy działającej blokadzie zakres to jedna wartość, a przy automatycznym AGC widać, jak skacze wzmocnienie,
- `blokada=TAK/NIE`,
- `zgubione`: luki w numerach pakietów nadajnika,
- `kolejka_pelna`: pakiety, których port szeregowy nie zdążył wysłać,
- `odrzucone`: pakiety od nadajnika, ale nie HT20 albo odebrane z błędem.
