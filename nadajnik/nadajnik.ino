#include "freertos/FreeRTOS.h"
#include "esp_wifi.h"
#include "esp_log.h"
#include "esp_timer.h"
static const char* TAG = "CSI_SENDER";
wifi_init_config_t cfg = WIFI_INIT_CONFIG_DEFAULT();

void wifi_init() {
    ESP_ERROR_CHECK(esp_wifi_init(&cfg));
    ESP_ERROR_CHECK(esp_wifi_set_mode(WIFI_MODE_STA));
    ESP_ERROR_CHECK(esp_wifi_start());

    ESP_LOGI(TAG, "WiFi nadajnik jest i działa");
}

void send_ping_task(void *pvParameters) {
    uint8_t ping_packet[] = {0x08, 0x00, 0x01, 0x02, 0x03, 0x04};

    while(1) {


        esp_wifi_80211_tx(WIFI_IF_STA, ping_packet, sizeof(ping_packet), false);


        vTaskDelay(pdMS_TO_TICKS(50));


        static int counter = 0;
        if (++counter % 20 == 0) {
            ESP_LOGI(TAG, "Packets %d", counter);
        }
    }
}

void setup() {
    ESP_LOGI(TAG, "starting CSI");

    wifi_init();

    xTaskCreate(send_ping_task, "ping_task", 4096, NULL, 5, NULL);

    ESP_LOGI(TAG, "CSI nadajnik odpalony");
}

void loop() {
    vTaskDelay(pdMS_TO_TICKS(1000));
}