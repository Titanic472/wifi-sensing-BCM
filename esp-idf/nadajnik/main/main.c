// Nadajnik CSI (ESP-IDF): wysyla pakiety ESP-NOW (broadcast, HT20 MCS0)
// w stalym tempie CSI_SEND_HZ. Odbiornik liczy z nich CSI.
#include <stdio.h>
#include <string.h>

#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "esp_event.h"
#include "esp_idf_version.h"
#include "esp_mac.h"
#include "esp_netif.h"
#include "esp_now.h"
#include "esp_wifi.h"
#include "nvs_flash.h"

#include "../../wspolne.h"

#define TAG "CSI_SENDER"
#define LOGI(fmt, ...) printf("[%s] " fmt "\n", TAG, ##__VA_ARGS__)
#define LOGW(fmt, ...) printf("[%s] UWAGA: " fmt "\n", TAG, ##__VA_ARGS__)

// Stala moc nadawania w jednostkach 0.25 dBm (8..84). Stala moc = stala skala
// sygnalu w odbiorniku. Przy plytkach blisko siebie (< 1 m) mozna zmniejszyc,
// gdy odbiornik pokazuje nasycone wartosci CSI (okolo +-127).
#define TX_POWER_QDBM 60  // 15 dBm

static const uint8_t BROADCAST_ADDRESS[6] = {0xff, 0xff, 0xff, 0xff, 0xff, 0xff};
static const uint8_t SENDER_MAC[6] = CSI_SENDER_MAC;

static void warn_on_error(const char *what, esp_err_t err) {
    if (err != ESP_OK) LOGW("%s: %s", what, esp_err_to_name(err));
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
    ESP_ERROR_CHECK(esp_wifi_set_mac(WIFI_IF_STA, SENDER_MAC));
    ESP_ERROR_CHECK(esp_wifi_set_bandwidth(WIFI_IF_STA, CSI_WIFI_BW_20MHZ));
    ESP_ERROR_CHECK(esp_wifi_start());
    // Bez oszczedzania energii: radio nie usypia, pakiety wychodza rowno co okres
    ESP_ERROR_CHECK(esp_wifi_set_ps(WIFI_PS_NONE));
    ESP_ERROR_CHECK(esp_wifi_set_channel(CSI_WIFI_CHANNEL, WIFI_SECOND_CHAN_NONE));
    warn_on_error("set_max_tx_power", esp_wifi_set_max_tx_power(TX_POWER_QDBM));

    ESP_ERROR_CHECK(esp_now_init());
    esp_now_peer_info_t peer = {0};
    memcpy(peer.peer_addr, BROADCAST_ADDRESS, 6);
    peer.channel = CSI_WIFI_CHANNEL;
    peer.ifidx = WIFI_IF_STA;
    peer.encrypt = false;
    ESP_ERROR_CHECK(esp_now_add_peer(&peer));

    // Domyslnie ESP-NOW nadaje 1 Mb/s (802.11b) - wtedy odbiornik nie dostaje
    // CSI z HT-LTF. Wymuszamy OFDM HT20, MCS0.
#if ESP_IDF_VERSION >= ESP_IDF_VERSION_VAL(5, 4, 0)
    esp_now_rate_config_t rate_config = {
        .phymode = WIFI_PHY_MODE_HT20,
        .rate = WIFI_PHY_RATE_MCS0_LGI,
        .ersu = false,
        .dcm = false,
    };
    warn_on_error("set_peer_rate_config", esp_now_set_peer_rate_config(BROADCAST_ADDRESS, &rate_config));
#else
    warn_on_error("config_espnow_rate", esp_wifi_config_espnow_rate(WIFI_IF_STA, WIFI_PHY_RATE_MCS0_LGI));
#endif
}

static void send_task(void *arg) {
    (void)arg;
    csi_ping_t ping = {.magic = CSI_MAGIC, .seq = 0};
    // vTaskDelayUntil trzyma staly okres (vTaskDelay dodawal czas wysylania i dryfowal)
    TickType_t last_wake = xTaskGetTickCount();
    const TickType_t period = pdMS_TO_TICKS(1000 / CSI_SEND_HZ);

    for (;;) {
        esp_err_t err = esp_now_send(BROADCAST_ADDRESS, (const uint8_t *)&ping, sizeof(ping));
        if (err != ESP_OK) LOGW("Blad wysylania ESP-NOW: %s", esp_err_to_name(err));
        ping.seq++;
        vTaskDelayUntil(&last_wake, period);
    }
}

void app_main(void) {
    LOGI("start nadajnika CSI");
    wifi_init();
    LOGI("MAC nadajnika: " MACSTR ", kanal %d, %d pakietow/s",
         MAC2STR(SENDER_MAC), CSI_WIFI_CHANNEL, CSI_SEND_HZ);
    xTaskCreate(send_task, "ping_task", 4096, NULL, 5, NULL);
    LOGI("CSI nadajnik odpalony");
}
