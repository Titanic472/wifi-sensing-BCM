#include "freertos/FreeRTOS.h"
#include "esp_event.h"
#include "esp_netif.h"
#include "esp_now.h"
#include "esp_wifi.h"
#include "esp_log.h"
#include "esp_idf_version.h"
#include <string.h>

#if __has_include("esp_mac.h")
#include "esp_mac.h"
#endif

static const char* TAG = "CSI_SENDER";

// Wlasne makra logowania przez printf - dzialaja niezaleznie od ustawienia
// "Core Debug Level" w Arduino IDE (ESP_LOGx przy poziomie None nic nie wypisuja).
#define LOGI(fmt, ...) printf("[%s] " fmt "\n", TAG, ##__VA_ARGS__)
#define LOGW(fmt, ...) printf("[%s] UWAGA: " fmt "\n", TAG, ##__VA_ARGS__)
static const uint8_t WIFI_CHANNEL = 6;

// Prawdziwy adres broadcast (wczesniej byla literowka w adresie)
static const uint8_t BROADCAST_ADDRESS[] = {0xff, 0xff, 0xff, 0xff, 0xff, 0xff};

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

static void log_own_mac() {
    uint8_t mac[6];
    esp_read_mac(mac, ESP_MAC_WIFI_STA);
    // Ten adres wpisz w odbiorniku jako SENDER_MAC
    LOGI("MAC nadajnika: %02x:%02x:%02x:%02x:%02x:%02x",
             mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]);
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

    // WAZNE: domyslnie ESP-NOW wysyla z 1 Mb/s (802.11b) i wtedy odbiornik
    // NIE dostaje CSI. Wymuszamy modulacje OFDM (HT, MCS0) i szerokosc 20 MHz.
#if ESP_IDF_VERSION >= ESP_IDF_VERSION_VAL(5, 0, 0)
    // Rdzen Arduino-ESP32 3.x (ESP-IDF 5)
    esp_err_t e = esp_wifi_set_bandwidth(WIFI_IF_STA, WIFI_BW20);
    if (e != ESP_OK) LOGW("set_bandwidth: %s", esp_err_to_name(e));

    esp_now_rate_config_t rate_config = {};
    rate_config.phymode = WIFI_PHY_MODE_HT20;
    rate_config.rate = WIFI_PHY_RATE_MCS0_LGI;
    rate_config.ersu = false;
    rate_config.dcm = false;
    e = esp_now_set_peer_rate_config(BROADCAST_ADDRESS, &rate_config);
    if (e != ESP_OK) LOGW("set_peer_rate_config: %s", esp_err_to_name(e));
#else
    // Rdzen Arduino-ESP32 2.x (ESP-IDF 4.4)
    esp_err_t e = esp_wifi_set_bandwidth(WIFI_IF_STA, WIFI_BW_HT20);
    if (e != ESP_OK) LOGW("set_bandwidth: %s", esp_err_to_name(e));
    e = esp_wifi_config_espnow_rate(WIFI_IF_STA, WIFI_PHY_RATE_MCS0_LGI);
    if (e != ESP_OK) LOGW("config_espnow_rate: %s", esp_err_to_name(e));
#endif

    LOGI("WiFi nadajnik jest i dziala");
}

void send_ping_task(void *pvParameters) {
    (void)pvParameters;
    uint32_t counter = 0;

    while (1) {
        esp_err_t err = esp_now_send(
            BROADCAST_ADDRESS,
            reinterpret_cast<const uint8_t*>(&counter),
            sizeof(counter)
        );
        if (err != ESP_OK) {
            LOGW("Blad wysylania ESP-NOW: %s", esp_err_to_name(err));
        }

        ++counter;
        vTaskDelay(pdMS_TO_TICKS(100));  // 10 pakietow na sekunde
    }
}

void setup() {
    Serial.begin(115200);
    delay(500);
    LOGI("start nadajnika CSI");

    wifi_init();
    log_own_mac();

    xTaskCreate(send_ping_task, "ping_task", 4096, NULL, 5, NULL);

    LOGI("CSI nadajnik odpalony");
}

void loop() {
    // Co 5 sekund przypominamy MAC, zeby latwo go odczytac z monitora portu
    vTaskDelay(pdMS_TO_TICKS(5000));
    log_own_mac();
}
