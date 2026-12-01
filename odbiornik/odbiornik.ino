#include "freertos/FreeRTOS.h"
#include "esp_wifi.h"
#include "esp_log.h"
//#include "esp_csi.h"
#include "esp_timer.h"
#include <string.h>

static const char* TAG = "CSI_RECEIVER";


static void csi_recv_cb(void *ctx, wifi_csi_info_t *info) {
    
    if (!info || !info->buf) {
        ESP_LOGW(TAG, "nie ma CSI(");
        return;
    }

    
    
    int16_t *csi_data = (int16_t*)info->buf;
    int data_len = info->len / 2; 

    
    int64_t timestamp = esp_timer_get_time() / 1000; 

    
    
    printf("CSI,%lld", timestamp);

    
    for(int i = 0; i < data_len; i++) {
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
        .manu_scale = false        
    };

    
    ESP_ERROR_CHECK(esp_wifi_set_csi_config(&csi_config));

    
    ESP_ERROR_CHECK(esp_wifi_set_csi_rx_cb(csi_recv_cb, NULL));

    
    ESP_ERROR_CHECK(esp_wifi_set_csi(true));

    ESP_LOGI(TAG, "CSI initialized");
}

void wifi_init() {
    wifi_init_config_t cfg = WIFI_INIT_CONFIG_DEFAULT();
    ESP_ERROR_CHECK(esp_wifi_init(&cfg));
    ESP_ERROR_CHECK(esp_wifi_set_mode(WIFI_MODE_STA));
    ESP_ERROR_CHECK(esp_wifi_start());

    ESP_LOGI(TAG, "WiFi odbiornik odpalony");
}

void setup() {
    ESP_LOGI(TAG, "starting CSI");

    
    wifi_init();

    
    csi_init();

    ESP_LOGI(TAG, "WiFi odbiornik odpalony, dane zaraz będą na serialu");
}

void loop() {
    vTaskDelay(pdMS_TO_TICKS(1000));
    ESP_LOGI(TAG, "Działamy...");
}