#include "freertos/FreeRTOS.h"
#include "esp_event.h"
#include "esp_netif.h"
#include "esp_now.h"
#include "esp_wifi.h"
#include "esp_log.h"
#include "esp_timer.h"
#include <string.h>

static const char* TAG = "CSI_RECEIVER";

// Wlasne makra logowania przez printf - dzialaja niezaleznie od ustawienia
// "Core Debug Level" w Arduino IDE (ESP_LOGx przy poziomie None nic nie wypisuja).
#define LOGI(fmt, ...) printf("[%s] " fmt "\n", TAG, ##__VA_ARGS__)
#define LOGW(fmt, ...) printf("[%s] UWAGA: " fmt "\n", TAG, ##__VA_ARGS__)
static const uint8_t WIFI_CHANNEL = 6;
static const uint8_t BROADCAST_ADDRESS[] = {0xff, 0xff, 0xff, 0xff, 0xff, 0xff};

// Predkosc portu szeregowego. Musi byc taka sama w skrypcie Pythona (--baudrate).
static const uint32_t SERIAL_BAUD = 115200;

// ================== USTAWIENIE WYMAGANE ==================
// Wpisz tutaj MAC nadajnika (nadajnik wypisuje go w monitorze portu).
// Przyklad: {0x24, 0x6f, 0x28, 0xaa, 0xbb, 0xcc}
// Dopoki jest same zera, filtr jest WYLACZONY i odbiornik lapie
// ramki od wszystkich urzadzen na kanale (routery, telefony itd.).
static const uint8_t SENDER_MAC[6] = {0x20, 0x50, 0x0d, 0x8b, 0xf8, 0x48};
// =========================================================

// ---------- Skalowanie CSI (wplyw na AGC / wzmocnienie FFT) ----------
// 0 = automatyczne skalowanie wartosci CSI przez uklad (domyslne, amplituda
//     moze skakac miedzy ramkami wraz z wzmocnieniem FFT)
// 1 = stale, reczne przesuniecie bitowe CSI_SCALE_SHIFT (0..15) - usuwa
//     zmiennosc skalowania, ale NIE blokuje wzmocnienia AGC odbiornika.
// Dobor: jesli wartosci w CSI lataja przy +-127 (saturacja) zmniejsz shift,
// jesli sa bardzo male (kilka jednostek) zwieksz.
#define CSI_FIXED_SCALE 0
#define CSI_SCALE_SHIFT 4
// ----------------------------------------------------------------------

static bool filter_enabled = false;

// Liczniki diagnostyczne (wypisywane w loop co 2 s)
static volatile uint32_t cnt_all = 0;       // wszystkie ramki z CSI (z dowolnego urzadzenia)
static volatile uint32_t cnt_matched = 0;   // ramki z naszego nadajnika
static volatile uint8_t last_mac[6] = {0};  // zrodlo ostatniej ramki

static void init_network_stack() {
    esp_err_t err = esp_event_loop_create_default();
    if (err != ESP_OK && err != ESP_ERR_INVALID_STATE) {
        ESP_ERROR_CHECK(err);
    }

    err = esp_netif_init();
    if (err != ESP_OK && err != ESP_ERR_INVALID_STATE) {
        ESP_ERROR_CHECK(err);
    }
}

static void csi_recv_cb(void *ctx, wifi_csi_info_t *info) {
    if (!info || !info->buf) {
        LOGW("brak danych CSI");
        return;
    }

    cnt_all++;
    for (int i = 0; i < 6; i++) last_mac[i] = info->mac[i];

    // Filtr: przetwarzamy tylko ramki wyslane przez nasz nadajnik
    if (filter_enabled && memcmp(info->mac, SENDER_MAC, 6) != 0) {
        return;
    }

    cnt_matched++;

    int8_t *csi_data = info->buf;
    int data_len = info->len;

    int64_t timestamp = esp_timer_get_time() / 1000;  // ms

    // Format: CSI,znacznik_czasu,re1,im1,re2,im2,...
    printf("CSI,%lld", timestamp);
    for (int i = 0; i < data_len; i++) {
        printf(",%d", csi_data[i]);
    }
    printf("\n");

    if (info->rx_ctrl.rssi != 0) {
        printf("RSSI,%lld,%d\n", timestamp, info->rx_ctrl.rssi);
    }
}

void csi_init() {
    wifi_csi_config_t csi_config = {
        .lltf_en = true,
        .htltf_en = true,
        .stbc_htltf2_en = true,
        .ltf_merge_en = false,
        .channel_filter_en = false,
        .manu_scale = (CSI_FIXED_SCALE != 0),
        .shift = CSI_SCALE_SHIFT
    };

    ESP_ERROR_CHECK(esp_wifi_set_promiscuous(true));
    ESP_ERROR_CHECK(esp_wifi_set_csi_config(&csi_config));
    ESP_ERROR_CHECK(esp_wifi_set_csi_rx_cb(csi_recv_cb, NULL));
    ESP_ERROR_CHECK(esp_wifi_set_csi(true));

    LOGI("CSI zainicjalizowane");
}

void wifi_init() {
    init_network_stack();

    wifi_init_config_t cfg = WIFI_INIT_CONFIG_DEFAULT();
    ESP_ERROR_CHECK(esp_wifi_init(&cfg));
    ESP_ERROR_CHECK(esp_wifi_set_mode(WIFI_MODE_STA));
    ESP_ERROR_CHECK(esp_wifi_start());
    ESP_ERROR_CHECK(esp_wifi_set_channel(WIFI_CHANNEL, WIFI_SECOND_CHAN_NONE));
    ESP_ERROR_CHECK(esp_now_init());

    esp_now_peer_info_t peer = {};
    memcpy(peer.peer_addr, BROADCAST_ADDRESS, sizeof(BROADCAST_ADDRESS));
    peer.channel = WIFI_CHANNEL;
    peer.ifidx = WIFI_IF_STA;
    peer.encrypt = false;
    ESP_ERROR_CHECK(esp_now_add_peer(&peer));

    LOGI("WiFi odbiornik odpalony");
}

void setup() {
    Serial.begin(SERIAL_BAUD);
    LOGI("start odbiornika CSI");

    // Filtr wlaczamy tylko gdy MAC nadajnika zostal ustawiony
    for (int i = 0; i < 6; i++) {
        if (SENDER_MAC[i] != 0) {
            filter_enabled = true;
            break;
        }
    }

    if (filter_enabled) {
        LOGI("Filtr MAC wlaczony: %02x:%02x:%02x:%02x:%02x:%02x",
                 SENDER_MAC[0], SENDER_MAC[1], SENDER_MAC[2],
                 SENDER_MAC[3], SENDER_MAC[4], SENDER_MAC[5]);
    } else {
        LOGW("SENDER_MAC nie ustawiony, filtr wylaczony - dane beda z calego otoczenia");
    }

    wifi_init();
    csi_init();

    LOGI("Odbiornik gotowy, dane CSI pojawia sie na porcie szeregowym");
}

void loop() {
    // Raz na 2 s: ile ramek CSI przyszlo ogolem, ile od nadajnika i od kogo ostatnia
    vTaskDelay(pdMS_TO_TICKS(2000));
    LOGI("STAT: CSI razem=%u, od nadajnika=%u, ostatni MAC=%02x:%02x:%02x:%02x:%02x:%02x",
         (unsigned)cnt_all, (unsigned)cnt_matched,
         last_mac[0], last_mac[1], last_mac[2], last_mac[3], last_mac[4], last_mac[5]);
}
