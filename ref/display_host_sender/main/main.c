/*
 * ESP32-S3 模拟主机，只做磁吸屏需要的两件事：
 * 1. 用芯片公有地址发传统不可连接广播（公司号 0x0F06，0x80 / 0x81 / 0x85）
 * 2. 同时用另一路可连接广播给上位机（FF00/FF01/FF02/FF03，明文 Modbus 与 XMODEM 升级）
 *
 * 上位机连上后前缀 bit15 置 1：未连接 0x4000，已连接 0xC000。bit14/13 填 2 表示加密。
 * 磁吸屏自己不连接主机，它只扫描这路广播并核对地址。
 *
 * 编译（ESP-IDF 6.1.0，目标 esp32s3）：
 *   idf.py set-target esp32s3
 *   idf.py build
 */

#include "esp_idf_version.h"
#include "esp_log.h"
#include "link.h"
#include "nvs_flash.h"

#if ESP_IDF_VERSION < ESP_IDF_VERSION_VAL(6, 1, 0)
#error "本工程需要 ESP-IDF 6.1.0 或更新版本"
#endif

void app_main(void)
{
    esp_err_t err = nvs_flash_init();
    if (err == ESP_ERR_NVS_NO_FREE_PAGES || err == ESP_ERR_NVS_NEW_VERSION_FOUND) {
        ESP_ERROR_CHECK(nvs_flash_erase());
        err = nvs_flash_init();
    }
    ESP_ERROR_CHECK(err);
    link_start();
}
