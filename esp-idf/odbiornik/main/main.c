// Odbiornik CSI (ESP-IDF).
//
// Wyjscie na porcie szeregowym jest zgodne z pakietem wifi_sensing:
//   CSI,<ms>,v1,v2,...      (int8 z bufora CSI: LLTF + HT-LTF, 256 wartosci)
//   RSSI,<ms>,<dBm>
//   [CSI_RECEIVER] ...      (logi i statystyka co 2 s)
//
// Poprawa jakosci danych wzgledem wersji Arduino:
// - blokada AGC (tylko ESP32-S3/C3/C5/C6/C61): po GAIN_CALIB_PACKETS pakietach
//   od nadajnika liczona jest linia bazowa wzmocnienia (AGC + FFT) i wzmocnienie
//   zostaje na niej wymuszone. Klasyczne ESP32 tego nie ma - komponent
//   esp_csi_gain_ctrl dostarcza dla niego pusta biblioteke, a uklad nie podaje
//   wzmocnienia w rx_ctrl. Tam skale pakietu wyrownuje normalizacja w Pythonie
//   (filtr agc_normalization), a STAT pokazuje zakres RSSI,
// - tylko nasze pakiety: MAC nadajnika + znacznik w tresci + HT20 bez bledow,
//   wiec wszystkie ramki maja ta sama dlugosc i uklad podnosnych,
// - pierwsze 4 bajty bufora CSI (na ESP32 nieprawidlowe, first_word_invalid)
//   sa zerowane - wczesniej dawaly stale "smieciowe" podnosne,
// - callback Wi-Fi tylko kopiuje dane do kolejki; wypisywanie robi osobne
//   zadanie (printf w callbacku blokowal stos Wi-Fi i gubil pakiety),
// - numer kolejny z nadajnika -> licznik zgubionych pakietow w STAT,
// - bez oszczedzania energii (WIFI_PS_NONE).
#include <stdio.h>
#include <string.h>

#include "freertos/FreeRTOS.h"
#include "freertos/queue.h"
#include "freertos/task.h"
#include "esp_csi_gain_ctrl.h"
#include "esp_event.h"
#include "esp_mac.h"
#include "esp_netif.h"
#include "esp_now.h"
#include "esp_timer.h"
#include "esp_wifi.h"
#include "nvs_flash.h"

#include "../../wspolne.h"

#define TAG "CSI_RECEIVER"
#define LOGI(fmt, ...) printf("[%s] " fmt "\n", TAG, ##__VA_ARGS__)
#define LOGW(fmt, ...) printf("[%s] UWAGA: " fmt "\n", TAG, ##__VA_ARGS__)

// ---------------- Ustawienia ----------------
// 1 = zablokuj AGC na linii bazowej (zalecane), 0 = AGC automatyczne
// (wtedy w STAT widac, jak bardzo skacze wzmocnienie).
// Dziala tylko na ukladach, dla ktorych komponent ma implementacje
// (WIFI_CSI_PHY_GAIN_ENABLE z esp_csi_gain_ctrl.h); na ESP32 jest ignorowane.
#define FORCE_GAIN 1

#if defined(WIFI_CSI_PHY_GAIN_ENABLE)
#define GAIN_CTRL 1
#else
#define GAIN_CTRL 0
#endif
// Ile pakietow od nadajnika zbierac do linii bazowej wzmocnienia. Przy 10/s
// to 5 s - konczy sie przed kalibracja w Pythonie (10 s opoznienia).
// W tym czasie nikt nie powinien stac miedzy plytkami.
#define GAIN_CALIB_PACKETS 50
// --------------------------------------------

#define CSI_MAX_LEN 384
#define QUEUE_LEN 16

typedef struct {
    int64_t t_ms;
    int8_t rssi;
    uint16_t len;
    int8_t buf[CSI_MAX_LEN];
} csi_item_t;

static const uint8_t SENDER_MAC[6] = CSI_SENDER_MAC;
static QueueHandle_t s_queue;

// Statystyka (pisze callback Wi-Fi, czyta zadanie STAT)
static volatile uint32_t s_cnt_all;       // wszystkie ramki z CSI
static volatile uint32_t s_cnt_matched;   // nasze, przyjete
static volatile uint32_t s_cnt_rejected;  // od nadajnika, ale zly typ/blad/dlugosc
static volatile uint32_t s_cnt_lost;      // luki w numerach kolejnych
static volatile uint32_t s_cnt_dropped;   // pelna kolejka (port szeregowy nie nadaza)
static volatile int8_t s_rssi_min = 127, s_rssi_max = -128;  // zakres od ostatniego STAT
#if GAIN_CTRL
static volatile uint8_t s_last_agc;
static volatile int8_t s_last_fft;
static volatile uint8_t s_agc_min = 255, s_agc_max = 0;  // zakres od ostatniego STAT
static volatile bool s_gain_locked;
static uint8_t s_base_agc;
static int8_t s_base_fft;
#endif

static bool payload_seq(const wifi_csi_info_t *info, uint32_t *seq) {
    // Szukamy znacznika w tresci ramki zamiast polegac na stalym przesunieciu
    // naglowka ESP-NOW.
    if (!info->payload || info->payload_len < sizeof(csi_ping_t)) return false;
    for (int i = 0; i + (int)sizeof(csi_ping_t) <= info->payload_len; i++) {
        csi_ping_t p;
        memcpy(&p, info->payload + i, sizeof(p));
        if (p.magic == CSI_MAGIC) {
            *seq = p.seq;
            return true;
        }
    }
    return false;
}

static void handle_gain(const wifi_pkt_rx_ctrl_t *rx_ctrl) {
    if (rx_ctrl->rssi < s_rssi_min) s_rssi_min = rx_ctrl->rssi;
    if (rx_ctrl->rssi > s_rssi_max) s_rssi_max = rx_ctrl->rssi;
#if GAIN_CTRL
    static uint32_t recorded;
    uint8_t agc;
    int8_t fft;
    esp_csi_gain_ctrl_get_rx_gain(rx_ctrl, &agc, &fft);
    s_last_agc = agc;
    s_last_fft = fft;
    if (agc < s_agc_min) s_agc_min = agc;
    if (agc > s_agc_max) s_agc_max = agc;

    if (!FORCE_GAIN || s_gain_locked) return;
    // Zbieramy dalej, dopoki komponent nie uzna linii bazowej za gotowa
    esp_csi_gain_ctrl_record_rx_gain(agc, fft);
    if (++recorded < GAIN_CALIB_PACKETS) return;
    if (esp_csi_gain_ctrl_get_rx_gain_baseline(&s_base_agc, &s_base_fft) == ESP_OK &&
        esp_csi_gain_ctrl_set_rx_force_gain(s_base_agc, s_base_fft) == ESP_OK) {
        s_gain_locked = true;
    }
#endif
}

static void csi_rx_cb(void *ctx, wifi_csi_info_t *info) {
    (void)ctx;
    if (!info || !info->buf) return;
    s_cnt_all++;

    if (memcmp(info->mac, SENDER_MAC, 6) != 0) return;

    uint32_t seq;
    if (!payload_seq(info, &seq)) return;

    const wifi_pkt_rx_ctrl_t *rx = &info->rx_ctrl;
    // Tylko HT (802.11n), 20 MHz, odebrane bez bledu -> staly uklad bufora
    if (rx->sig_mode != 1 || rx->cwb != 0 || rx->rx_state != 0 ||
        info->len <= 0 || info->len > CSI_MAX_LEN) {
        s_cnt_rejected++;
        return;
    }

    static bool have_seq;
    static uint32_t last_seq;
    if (have_seq && seq > last_seq + 1) s_cnt_lost += seq - last_seq - 1;
    have_seq = true;
    last_seq = seq;

    handle_gain(rx);
    s_cnt_matched++;

    csi_item_t item;
    item.t_ms = esp_timer_get_time() / 1000;  // czas odbioru, nie wypisania
    item.rssi = rx->rssi;
    item.len = info->len;
    memcpy(item.buf, info->buf, info->len);
    if (info->first_word_invalid) memset(item.buf, 0, 4);

    if (xQueueSend(s_queue, &item, 0) != pdTRUE) s_cnt_dropped++;
}

// Szybkie formatowanie int8 (snprintf na kazda wartosc jest wolny)
static char *put_int(char *p, int v) {
    if (v < 0) { *p++ = '-'; v = -v; }
    if (v >= 100) *p++ = '0' + v / 100;
    if (v >= 10) *p++ = '0' + (v / 10) % 10;
    *p++ = '0' + v % 10;
    return p;
}

static void print_task(void *arg) {
    (void)arg;
    static csi_item_t item;
    static char line[32 + CSI_MAX_LEN * 5];
    for (;;) {
        if (xQueueReceive(s_queue, &item, portMAX_DELAY) != pdTRUE) continue;
        char *p = line + sprintf(line, "CSI,%lld", (long long)item.t_ms);
        for (int i = 0; i < item.len; i++) {
            *p++ = ',';
            p = put_int(p, item.buf[i]);
        }
        p += sprintf(p, "\nRSSI,%lld,%d\n", (long long)item.t_ms, item.rssi);
        fwrite(line, 1, p - line, stdout);
        fflush(stdout);
    }
}

static void wifi_init(void) {
    esp_err_t err = nvs_flash_init();
    if (err == ESP_ERR_NVS_NO_FREE_PAGES || err == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        ESP_ERROR_CHECK(nvs_flash_erase());
        err = nvs_flash_init();
    }
    ESP_ERROR_CHECK(err);
    ESP_ERROR_CHECK(esp_netif_init());
    ESP_ERROR_CHECK(esp_event_loop_create_default());

    wifi_init_config_t cfg = WIFI_INIT_CONFIG_DEFAULT();
    ESP_ERROR_CHECK(esp_wifi_init(&cfg));
    ESP_ERROR_CHECK(esp_wifi_set_storage(WIFI_STORAGE_RAM));
    ESP_ERROR_CHECK(esp_wifi_set_mode(WIFI_MODE_STA));
    ESP_ERROR_CHECK(esp_wifi_set_bandwidth(WIFI_IF_STA, WIFI_BW_HT20));
    ESP_ERROR_CHECK(esp_wifi_start());
    ESP_ERROR_CHECK(esp_wifi_set_ps(WIFI_PS_NONE));
    ESP_ERROR_CHECK(esp_wifi_set_channel(CSI_WIFI_CHANNEL, WIFI_SECOND_CHAN_NONE));
    ESP_ERROR_CHECK(esp_now_init());
}

static void csi_init(void) {
    wifi_csi_config_t csi_config = {
        .lltf_en = true,            // uklad 256 wartosci jak dotad (zgodny z
        .htltf_en = true,           // nagraniami i kalibracjami)
        .stbc_htltf2_en = false,    // nadajnik nie uzywa STBC
        .ltf_merge_en = false,
        .channel_filter_en = false, // surowe podnosne, bez wygladzania sasiednich
        .manu_scale = false,        // skale ustala wymuszone wzmocnienie FFT
        .shift = 0,
    };
    ESP_ERROR_CHECK(esp_wifi_set_promiscuous(true));
    ESP_ERROR_CHECK(esp_wifi_set_csi_config(&csi_config));
    ESP_ERROR_CHECK(esp_wifi_set_csi_rx_cb(csi_rx_cb, NULL));
    ESP_ERROR_CHECK(esp_wifi_set_csi(true));
}

void app_main(void) {
    LOGI("start odbiornika CSI");
    s_queue = xQueueCreate(QUEUE_LEN, sizeof(csi_item_t));
    xTaskCreate(print_task, "csi_print", 4096, NULL, 4, NULL);

    wifi_init();
    csi_init();
    LOGI("Filtr MAC: " MACSTR ", kanal %d, AGC: %s",
         MAC2STR(SENDER_MAC), CSI_WIFI_CHANNEL,
         !GAIN_CTRL ? "automatyczne (ten uklad nie obsluguje blokady)"
         : FORCE_GAIN ? "blokada po kalibracji wzmocnienia" : "automatyczne");
    LOGI("Odbiornik gotowy, dane CSI pojawia sie na porcie szeregowym");

#if GAIN_CTRL
    bool lock_reported = false;
#endif
    // Cala linia skladana w buforze i wypisana jednym wywolaniem, zeby nie
    // przeplotla sie z linia CSI z zadania csi_print.
    static char stat[256];
    for (;;) {
        vTaskDelay(pdMS_TO_TICKS(2000));
        int n = snprintf(stat, sizeof(stat),
                         "[%s] STAT: CSI razem=%lu, od nadajnika=%lu, odrzucone=%lu, zgubione=%lu, "
                         "kolejka_pelna=%lu, rssi %d..%d",
                         TAG, (unsigned long)s_cnt_all, (unsigned long)s_cnt_matched,
                         (unsigned long)s_cnt_rejected, (unsigned long)s_cnt_lost,
                         (unsigned long)s_cnt_dropped, s_rssi_min, s_rssi_max);
        s_rssi_min = 127;
        s_rssi_max = -128;
#if GAIN_CTRL
        n += snprintf(stat + n, sizeof(stat) - n, ", agc=%u (zakres %u-%u) fft=%d, blokada=%s",
                      s_last_agc, s_agc_min, s_agc_max, s_last_fft,
                      s_gain_locked ? "TAK" : "NIE");
        s_agc_min = 255;
        s_agc_max = 0;
        if (s_gain_locked && !lock_reported) {
            n += snprintf(stat + n, sizeof(stat) - n, "\n[%s] AGC zablokowane: agc=%u fft=%d",
                          TAG, s_base_agc, s_base_fft);
            lock_reported = true;
        }
#endif
        printf("%s\n", stat);
    }
}
