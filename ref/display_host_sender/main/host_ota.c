#include "host_ota.h"

#include <string.h>

#include "esp_log.h"
#include "esp_ota_ops.h"
#include "esp_system.h"
#include "ff00.h"
#include "freertos/FreeRTOS.h"
#include "freertos/queue.h"
#include "freertos/task.h"

static const char *TAG = "host_ota";

#define CHUNK_MAX 256
#define XMODEM_PACKET 1029
#define XMODEM_DATA 1024
#define OTA_REG 0x02BC

#define X_STX 0x02
#define X_ETX 0x03
#define X_EOT 0x04
#define X_ACK 0x06
#define X_NAK 0x15
#define X_CAN 0x18
#define X_C 0x43

#define KIND_DATA 1
#define KIND_WAKE 2

typedef struct {
    uint8_t kind;
    uint16_t len;
    uint32_t epoch;
    uint8_t data[CHUNK_MAX];
} rx_msg_t;

static QueueHandle_t s_queue;
static volatile uint32_t s_epoch;
static uint8_t s_buf[XMODEM_PACKET + CHUNK_MAX];
static size_t s_len;
static bool s_xmodem;
static uint8_t s_expect;
static bool s_have_block;
static esp_ota_handle_t s_ota;
static const esp_partition_t *s_part;
static uint32_t s_blocks;

static uint16_t crc16_modbus(const uint8_t *data, size_t len)
{
    uint16_t crc = 0xFFFF;
    for (size_t i = 0; i < len; i++) {
        crc ^= data[i];
        for (int bit = 0; bit < 8; bit++) {
            if (crc & 1) {
                crc = (uint16_t)((crc >> 1) ^ 0xA001);
            } else {
                crc >>= 1;
            }
        }
    }
    return crc;
}

static uint16_t crc16_xmodem(const uint8_t *data, size_t len)
{
    uint16_t crc = 0;
    for (size_t i = 0; i < len; i++) {
        crc ^= (uint16_t)data[i] << 8;
        for (int bit = 0; bit < 8; bit++) {
            if (crc & 0x8000) {
                crc = (uint16_t)((crc << 1) ^ 0x1021);
            } else {
                crc <<= 1;
            }
        }
    }
    return crc;
}

static void append_crc(uint8_t *frame, size_t body)
{
    uint16_t crc = crc16_modbus(frame, body);
    frame[body] = (uint8_t)crc;
    frame[body + 1] = (uint8_t)(crc >> 8);
}

static void notify_raw(const uint8_t *data, uint16_t len)
{
    ff00_notify(data, len);
}

static void reply_exception(uint8_t slave, uint8_t fc, uint8_t code)
{
    uint8_t frame[5] = {slave, (uint8_t)(fc | 0x80), code, 0, 0};
    append_crc(frame, 3);
    notify_raw(frame, sizeof(frame));
}

static void reply_fixed(const uint8_t *req)
{
    uint8_t frame[8];
    memcpy(frame, req, 6);
    append_crc(frame, 6);
    notify_raw(frame, sizeof(frame));
}

static void reply_read(uint8_t slave, uint8_t fc, uint16_t count)
{
    uint8_t frame[3 + 240 + 2];
    size_t body;

    if (count == 0 || count > 120) {
        reply_exception(slave, fc, 0x03);
        return;
    }
    frame[0] = slave;
    frame[1] = fc;
    frame[2] = (uint8_t)(count * 2);
    memset(&frame[3], 0, count * 2);
    body = 3 + (size_t)count * 2;
    append_crc(frame, body);
    notify_raw(frame, (uint16_t)(body + 2));
}

static void ota_cleanup(void)
{
    if (s_ota != 0) {
        esp_ota_abort(s_ota);
        s_ota = 0;
    }
    s_part = NULL;
    s_xmodem = false;
    s_len = 0;
    s_expect = 1;
    s_have_block = false;
    s_blocks = 0;
}

static bool begin_slot(void)
{
    esp_err_t err;

    if (s_ota != 0) {
        esp_ota_abort(s_ota);
        s_ota = 0;
    }
    s_part = esp_ota_get_next_update_partition(NULL);
    if (s_part == NULL) {
        ESP_LOGE(TAG, "没有下一 OTA 分区，无法升级");
        return false;
    }
    err = esp_ota_begin(s_part, OTA_SIZE_UNKNOWN, &s_ota);
    if (err != ESP_OK) {
        ESP_LOGE(TAG, "擦除升级分区失败 %s", esp_err_to_name(err));
        s_ota = 0;
        return false;
    }
    ESP_LOGI(TAG, "升级写入 %s @0x%lx", s_part->label, (unsigned long)s_part->address);
    return true;
}

static void send_byte(uint8_t value)
{
    notify_raw(&value, 1);
}

static void finish_and_reboot(uint32_t epoch)
{
    esp_err_t err;

    if (s_epoch != epoch || s_ota == 0 || s_part == NULL) {
        ota_cleanup();
        send_byte(X_NAK);
        return;
    }
    err = esp_ota_end(s_ota);
    s_ota = 0;
    if (err != ESP_OK) {
        ESP_LOGE(TAG, "校验固件失败 %s", esp_err_to_name(err));
        ota_cleanup();
        send_byte(X_NAK);
        return;
    }
    err = esp_ota_set_boot_partition(s_part);
    if (err != ESP_OK) {
        ESP_LOGE(TAG, "设置启动分区失败 %s", esp_err_to_name(err));
        ota_cleanup();
        send_byte(X_NAK);
        return;
    }
    send_byte(X_ACK);
    ESP_LOGI(TAG, "升级完成，共 %lu 包，即将重启", (unsigned long)s_blocks);
    vTaskDelay(pdMS_TO_TICKS(200));
    esp_restart();
}

static void handle_xmodem(uint32_t epoch)
{
    while (s_xmodem && s_len > 0 && s_epoch == epoch) {
        uint8_t mark = s_buf[0];
        uint16_t crc;
        uint8_t seq;
        esp_err_t err;

        if (mark == X_EOT) {
            memmove(s_buf, s_buf + 1, s_len - 1);
            s_len -= 1;
            finish_and_reboot(epoch);
            return;
        }
        if (mark == X_ETX || mark == X_CAN) {
            memmove(s_buf, s_buf + 1, s_len - 1);
            s_len -= 1;
            ESP_LOGW(TAG, "上位机取消升级");
            ota_cleanup();
            if (mark == X_ETX) {
                send_byte(X_ACK);
            }
            return;
        }
        if (mark != X_STX) {
            memmove(s_buf, s_buf + 1, s_len - 1);
            s_len -= 1;
            continue;
        }
        if (s_len < XMODEM_PACKET) {
            return;
        }
        seq = s_buf[1];
        if ((uint8_t)(seq ^ 0xFF) != s_buf[2]) {
            s_len = 0;
            send_byte(X_NAK);
            return;
        }
        crc = crc16_xmodem(&s_buf[3], XMODEM_DATA);
        if (s_buf[3 + XMODEM_DATA] != (uint8_t)(crc >> 8) ||
            s_buf[3 + XMODEM_DATA + 1] != (uint8_t)crc) {
            s_len = 0;
            send_byte(X_NAK);
            return;
        }
        if (s_have_block && seq == (uint8_t)(s_expect - 1)) {
            memmove(s_buf, s_buf + XMODEM_PACKET, s_len - XMODEM_PACKET);
            s_len -= XMODEM_PACKET;
            send_byte(X_ACK);
            continue;
        }
        if (seq != s_expect) {
            memmove(s_buf, s_buf + XMODEM_PACKET, s_len - XMODEM_PACKET);
            s_len -= XMODEM_PACKET;
            send_byte(X_NAK);
            continue;
        }
        err = esp_ota_write(s_ota, &s_buf[3], XMODEM_DATA);
        memmove(s_buf, s_buf + XMODEM_PACKET, s_len - XMODEM_PACKET);
        s_len -= XMODEM_PACKET;
        if (err != ESP_OK || s_epoch != epoch) {
            ESP_LOGE(TAG, "写入第 %u 包失败 %s", seq, esp_err_to_name(err));
            ota_cleanup();
            send_byte(X_NAK);
            return;
        }
        s_have_block = true;
        s_expect = (uint8_t)(seq + 1);
        s_blocks++;
        if ((s_blocks % 16) == 1) {
            ESP_LOGI(TAG, "已写入 %lu 包", (unsigned long)s_blocks);
        }
        send_byte(X_ACK);
    }
}

static size_t modbus_len(const uint8_t *frame, size_t have)
{
    if (have < 2) {
        return 0;
    }
    switch (frame[1]) {
    case 0x03:
    case 0x04:
    case 0x06:
        return 8;
    case 0x10:
        if (have < 7) {
            return 0;
        }
        return (size_t)9 + frame[6];
    default:
        return 1;
    }
}

static void handle_modbus(uint32_t epoch)
{
    while (!s_xmodem && s_epoch == epoch) {
        size_t need;
        uint16_t addr;
        uint16_t qty;
        uint16_t crc;
        uint8_t fc;

        need = modbus_len(s_buf, s_len);
        if (need == 0) {
            return;
        }
        if (need == 1) {
            memmove(s_buf, s_buf + 1, s_len - 1);
            s_len -= 1;
            continue;
        }
        if (s_len < need) {
            return;
        }
        crc = crc16_modbus(s_buf, need - 2);
        if (s_buf[need - 2] != (uint8_t)crc || s_buf[need - 1] != (uint8_t)(crc >> 8)) {
            memmove(s_buf, s_buf + 1, s_len - 1);
            s_len -= 1;
            continue;
        }
        fc = s_buf[1];
        if (fc == 0x03 || fc == 0x04) {
            qty = (uint16_t)((s_buf[4] << 8) | s_buf[5]);
            reply_read(s_buf[0], fc, qty);
        } else if (fc == 0x06) {
            reply_fixed(s_buf);
        } else if (fc == 0x10) {
            addr = (uint16_t)((s_buf[2] << 8) | s_buf[3]);
            qty = (uint16_t)((s_buf[4] << 8) | s_buf[5]);
            reply_fixed(s_buf);
            if (addr == OTA_REG && qty >= 6 && s_buf[6] >= 12) {
                uint16_t fw_type = (uint16_t)((s_buf[9] << 8) | s_buf[10]);
                uint16_t packets = (uint16_t)((s_buf[15] << 8) | s_buf[16]);
                ESP_LOGI(TAG, "收到升级开始 类型=%u 包数=%u", fw_type, packets);
                if (begin_slot()) {
                    s_xmodem = true;
                    s_expect = 1;
                    s_have_block = false;
                    s_blocks = 0;
                    send_byte(X_C);
                } else {
                    send_byte(X_NAK);
                }
            }
        }
        memmove(s_buf, s_buf + need, s_len - need);
        s_len -= need;
        if (s_xmodem) {
            handle_xmodem(epoch);
            return;
        }
    }
}

static void absorb(const uint8_t *data, uint16_t len, uint32_t epoch)
{
    if (s_epoch != epoch) {
        return;
    }
    if (s_len + len > sizeof(s_buf)) {
        ESP_LOGW(TAG, "接收缓冲溢出，丢弃当前帧");
        s_len = 0;
        if (s_xmodem) {
            send_byte(X_NAK);
        }
        return;
    }
    memcpy(s_buf + s_len, data, len);
    s_len += len;
    if (s_xmodem) {
        handle_xmodem(epoch);
    } else {
        handle_modbus(epoch);
    }
}

static void ota_task(void *arg)
{
    (void)arg;
    for (;;) {
        rx_msg_t msg;

        if (xQueueReceive(s_queue, &msg, portMAX_DELAY) != pdTRUE) {
            continue;
        }
        if (msg.kind == KIND_WAKE) {
            if (s_xmodem || s_ota != 0) {
                ESP_LOGW(TAG, "连接断开，放弃未完成的升级");
            }
            ota_cleanup();
            continue;
        }
        if (msg.epoch != s_epoch) {
            continue;
        }
        absorb(msg.data, msg.len, msg.epoch);
    }
}

void host_ota_start(void)
{
    if (s_queue != NULL) {
        return;
    }
    s_queue = xQueueCreate(8, sizeof(rx_msg_t));
    if (s_queue == NULL) {
        ESP_LOGE(TAG, "创建升级队列失败");
        return;
    }
    if (xTaskCreate(ota_task, "host_ota", 8192, NULL, 5, NULL) != pdPASS) {
        ESP_LOGE(TAG, "创建升级任务失败");
    }
}

void host_ota_submit(const uint8_t *data, uint16_t len)
{
    rx_msg_t msg;

    if (s_queue == NULL || data == NULL || len > CHUNK_MAX) {
        return;
    }
    msg.kind = KIND_DATA;
    msg.len = len;
    msg.epoch = s_epoch;
    if (len > 0) {
        memcpy(msg.data, data, len);
    }
    if (xQueueSend(s_queue, &msg, 0) != pdTRUE) {
        ESP_LOGW(TAG, "升级队列已满，丢掉 %u 字节", len);
    }
}

void host_ota_on_disconnect(void)
{
    rx_msg_t msg;

    s_epoch++;
    if (s_queue == NULL) {
        return;
    }
    memset(&msg, 0, sizeof(msg));
    msg.kind = KIND_WAKE;
    xQueueSend(s_queue, &msg, 0);
}
