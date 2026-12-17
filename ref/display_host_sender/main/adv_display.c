#include "adv_display.h"

#include <string.h>

#include "esp_log.h"
#include "frame.h"
#include "host/ble_hs.h"
#include "host/ble_hs_mbuf.h"
#include "pc_gatt.h"

#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

static const char *TAG = "display_adv";

static portMUX_TYPE s_mux = portMUX_INITIALIZER_UNLOCKED;
static TaskHandle_t s_task;
static uint8_t s_addr[6];
static uint8_t s_plain80[FRAME_PLAIN_LEN];
static uint8_t s_plain81[FRAME_PLAIN_LEN];
static bool s_has81;
static bool s_enabled = true;
static bool s_connected;
static bool s_configured;
static bool s_on_air;
static TickType_t s_fast_until;
static uint8_t s_plain85[FRAME_PLAIN_LEN];
static uint8_t s_last_record = FRAME_RECORD_REALTIME;
static uint8_t s_phase;

static void notify_task(void)
{
    if (s_task != NULL) {
        xTaskNotifyGive(s_task);
    }
}

static int display_gap_event(struct ble_gap_event *event, void *arg)
{
    (void)arg;
    if (event->type == BLE_GAP_EVENT_ADV_COMPLETE && s_on_air) {
        s_on_air = false;
        notify_task();
    }
    return 0;
}

static bool fast_pair_active(void)
{
    bool active;
    TickType_t now = xTaskGetTickCount();
    taskENTER_CRITICAL(&s_mux);
    active = s_fast_until != 0 && now < s_fast_until;
    if (!active) {
        s_fast_until = 0;
    }
    taskEXIT_CRITICAL(&s_mux);
    return active;
}

static int apply_packet(const uint8_t packet[FRAME_ADV_LEN])
{
    struct os_mbuf *om = ble_hs_mbuf_from_flat(packet, FRAME_ADV_LEN);
    int rc;

    if (om == NULL) {
        return BLE_HS_ENOMEM;
    }
    rc = ble_gap_ext_adv_set_data(ADV_INST_DISPLAY, om);
    if (rc != 0) {
        ESP_LOGW(TAG, "更新磁吸屏广播失败 rc=%d", rc);
        return rc;
    }
    if (!s_on_air) {
        rc = ble_gap_ext_adv_start(ADV_INST_DISPLAY, 0, 0);
        if (rc != 0 && rc != BLE_HS_EALREADY) {
            ESP_LOGW(TAG, "启动磁吸屏广播失败 rc=%d", rc);
            return rc;
        }
        s_on_air = true;
    }
    return 0;
}

static void refresh_once(void)
{
    uint8_t plain[FRAME_PLAIN_LEN];
    uint8_t packet[FRAME_ADV_LEN];
    uint8_t record = FRAME_RECORD_REALTIME;
    bool enabled;
    bool connected;
    TickType_t now = xTaskGetTickCount();

    taskENTER_CRITICAL(&s_mux);
    enabled = s_enabled;
    connected = s_connected;
    if (s_fast_until != 0 && now < s_fast_until) {
        record = FRAME_RECORD_BIND;
        memcpy(plain, s_plain85, sizeof(plain));
    } else {
        s_fast_until = 0;
        s_phase++;
        if (s_has81 && (s_phase % 2) == 0) {
            record = FRAME_RECORD_SETTINGS;
            memcpy(plain, s_plain81, sizeof(plain));
        } else {
            memcpy(plain, s_plain80, sizeof(plain));
        }
    }
    taskEXIT_CRITICAL(&s_mux);

    if (!enabled) {
        if (s_on_air) {
            ble_gap_ext_adv_stop(ADV_INST_DISPLAY);
            s_on_air = false;
            pc_gatt_notify_status();
        }
        return;
    }
    if (!s_configured) {
        return;
    }

    frame_pack(packet, record, plain, connected);
    if (apply_packet(packet) == 0) {
        s_last_record = record;
        pc_gatt_notify_status();
    }
}

static void adv_task(void *arg)
{
    (void)arg;
    for (;;) {
        TickType_t wait = fast_pair_active() ? pdMS_TO_TICKS(200) : pdMS_TO_TICKS(1000);
        ulTaskNotifyTake(pdTRUE, wait);
        refresh_once();
    }
}

void adv_display_task_start(void)
{
    if (s_task != NULL) {
        return;
    }
    xTaskCreate(adv_task, "display_adv", 4096, NULL, 5, &s_task);
}

void adv_display_set_identity(const uint8_t addr[6])
{
    taskENTER_CRITICAL(&s_mux);
    memcpy(s_addr, addr, sizeof(s_addr));
    taskEXIT_CRITICAL(&s_mux);
}

int adv_display_begin(uint8_t own_addr_type)
{
    struct ble_gap_ext_adv_params params;
    uint8_t packet[FRAME_ADV_LEN];
    struct os_mbuf *om;
    int rc;

    memset(&params, 0, sizeof(params));
    params.legacy_pdu = 1;
    params.own_addr_type = own_addr_type;
    params.sid = ADV_INST_DISPLAY;
    params.primary_phy = BLE_HCI_LE_PHY_1M;
    params.secondary_phy = BLE_HCI_LE_PHY_1M;
    params.tx_power = 127;
    params.itvl_min = 0x00A0;
    params.itvl_max = 0x00A0;

    rc = ble_gap_ext_adv_configure(ADV_INST_DISPLAY, &params, NULL, display_gap_event, NULL);
    if (rc != 0) {
        ESP_LOGE(TAG, "配置磁吸屏广播失败 rc=%d", rc);
        return rc;
    }

    frame_pack(packet, FRAME_RECORD_REALTIME, s_plain80, false);
    om = ble_hs_mbuf_from_flat(packet, FRAME_ADV_LEN);
    if (om == NULL) {
        return BLE_HS_ENOMEM;
    }
    rc = ble_gap_ext_adv_set_data(ADV_INST_DISPLAY, om);
    if (rc != 0) {
        ESP_LOGE(TAG, "写入磁吸屏广播失败 rc=%d", rc);
        return rc;
    }
    rc = ble_gap_ext_adv_start(ADV_INST_DISPLAY, 0, 0);
    if (rc != 0) {
        ESP_LOGE(TAG, "启动磁吸屏广播失败 rc=%d", rc);
        return rc;
    }
    s_configured = true;
    s_on_air = true;
    s_last_record = FRAME_RECORD_REALTIME;
    ESP_LOGI(TAG, "磁吸屏广播已启动，间隔 100ms，地址是芯片公有地址");
    return 0;
}

void adv_display_set_connected(bool connected)
{
    taskENTER_CRITICAL(&s_mux);
    s_connected = connected;
    taskEXIT_CRITICAL(&s_mux);
    notify_task();
}

void adv_display_set_record(uint8_t record_type, const uint8_t plain[16])
{
    taskENTER_CRITICAL(&s_mux);
    if (record_type == FRAME_RECORD_SETTINGS) {
        memcpy(s_plain81, plain, FRAME_PLAIN_LEN);
        s_has81 = true;
    } else {
        memcpy(s_plain80, plain, FRAME_PLAIN_LEN);
    }
    taskEXIT_CRITICAL(&s_mux);
    notify_task();
}

void adv_display_set_enabled(bool enabled)
{
    taskENTER_CRITICAL(&s_mux);
    s_enabled = enabled;
    taskEXIT_CRITICAL(&s_mux);
    notify_task();
}

static void arm_fast(const uint8_t plain[FRAME_PLAIN_LEN])
{
    taskENTER_CRITICAL(&s_mux);
    memcpy(s_plain85, plain, FRAME_PLAIN_LEN);
    s_fast_until = xTaskGetTickCount() + pdMS_TO_TICKS(3000);
    s_enabled = true;
    taskEXIT_CRITICAL(&s_mux);
    notify_task();
}

void adv_display_fast_cmd(uint8_t cmd)
{
    uint8_t plain[FRAME_PLAIN_LEN];

    memset(plain, 0, sizeof(plain));
    plain[0] = cmd;
    if (cmd == 1) {
        taskENTER_CRITICAL(&s_mux);
        memcpy(&plain[1], s_addr, sizeof(s_addr));
        taskEXIT_CRITICAL(&s_mux);
    }
    arm_fast(plain);
}

void adv_display_status(uint8_t out[2])
{
    bool enabled;
    bool connected;
    bool pairing;
    TickType_t now = xTaskGetTickCount();

    taskENTER_CRITICAL(&s_mux);
    enabled = s_enabled && s_on_air;
    connected = s_connected;
    pairing = s_fast_until != 0 && now < s_fast_until;
    taskEXIT_CRITICAL(&s_mux);

    out[0] = (enabled ? 0x01 : 0) | (connected ? 0x02 : 0) | (pairing ? 0x04 : 0);
    out[1] = s_last_record;
}
