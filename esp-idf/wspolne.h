// Ustawienia wspolne dla nadajnika i odbiornika CSI (ESP-IDF).
// Oba projekty dolaczaja ten plik, wiec kanal, MAC i format ramki
// nie moga sie rozjechac miedzy plytkami.
#pragma once

#include <stdint.h>

// Kanal Wi-Fi (1..13). Wybierz najmniej zajety w pomieszczeniu: w linii STAT
// odbiornika "razem" >> "od nadajnika" oznacza duzo obcego ruchu na kanale.
#define CSI_WIFI_CHANNEL 6

// Tempo nadawania. Python (okno detektora, kalibracja) zaklada ~10 pakietow/s.
// Linia CSI ma ok. 800-900 znakow; przy 921600 bodow (konsola odbiornika,
// sdkconfig.defaults) port miesci ok. 100 takich linii/s. Organizatorzy prosza
// o mozliwie niskie tempo, bo wszystkie zespoly dziela pasmo.
#define CSI_SEND_HZ 10

// Staly MAC nadajnika (lokalnie administrowany, unicast). Nadajnik ustawia go
// sobie sam, wiec po wymianie plytki nie trzeba niczego przepisywac w odbiorniku.
#define CSI_SENDER_MAC {0x1a, 0x00, 0x00, 0xc5, 0x1c, 0x01}

// Tresc pakietu ESP-NOW: znacznik + numer kolejny. Znacznik pozwala odroznic
// nasze pakiety od innych, a numer kolejny - policzyc zgubione.
#define CSI_MAGIC 0x31495343u  // "CSI1" w little-endian

typedef struct __attribute__((packed)) {
    uint32_t magic;
    uint32_t seq;
} csi_ping_t;
