#include "adv_display.h"

#include <string.h>

#include "esp_log.h"
#include "esp_random.h"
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
static uint8_t s_host80[FRAME_PLAIN_LEN];
static uint8_t s_host81[FRAME_PLAIN_LEN];
static bool s_host_has81;
static uint8_t s_rand80[FRAME_PLAIN_LEN];
static uint8_t s_rand81[FRAME_PLAIN_LEN];
static bool s_rand_valid;
static TickType_t s_rand_tick;
static bool s_enabled = true;
static bool s_connected;
static bool s_configured;
static bool s_on_air;
static TickType_t s_fast_until;
static uint8_t s_plain85[FRAME_PLAIN_LEN];
static uint8_t s_last_record = FRAME_RECORD_REALTIME;
static uint8_t s_phase;

/* 2026-12-18 00:00:00 UTC。未连接时时间从这里按开机秒数往前走。 */
#define DEMO_UNIX_BASE 1797552000u

static uint32_t pick(uint32_t span)
{
    return span == 0 ? 0 : esp_random() % span;
}

static void fill_random(void)
{
    uint8_t realtime[FRAME_PLAIN_LEN];
    uint8_t settings[FRAME_PLAIN_LEN];
    uint8_t work = (uint8_t)pick(10);
    uint8_t ac_eco = (uint8_t)pick(3);
    uint8_t dc_eco = (uint8_t)pick(3);
    uint8_t charge = (uint8_t)pick(5);
    uint8_t soc = (uint8_t)pick(work == 4 ? 100 : 101);
    uint16_t energy = 0;
    uint16_t work_cfg;
    uint8_t status;
    uint8_t icons = 0;

    memset(realtime, 0, sizeof(realtime));
    memset(settings, 0, sizeof(settings));

    realtime[0] = soc;
    put_le16(&realtime[1], (uint16_t)pick(601));
    if (pick(2) != 0) {
        energy |= 1u << 8;
    }
    if (pick(2) != 0) {
        energy |= 1u << 9;
    }
    put_le16(&realtime[3], energy);
    put_le16(&realtime[5], (uint16_t)pick(3001));
    put_le16(&realtime[7], (uint16_t)pick(3001));
    status = (uint8_t)(pick(2) | (pick(3) << 2));
    if (work == 4 || pick(2) != 0) {
        status |= 1u << 4;
    }
    realtime[9] = status;

    put_le32(&settings[0], DEMO_UNIX_BASE + (uint32_t)(xTaskGetTickCount() / configTICK_RATE_HZ));
    settings[4] = work;
    put_le32(&settings[5], pick(100000));
    settings[9] = (uint8_t)pick(31);
    settings[10] = (uint8_t)(pick(6) | (pick(3) << 4));
    work_cfg = (uint16_t)(ac_eco | (dc_eco << 2) | (charge << 4));
    if (pick(2) != 0) {
        work_cfg |= 1u << 7;
    }
    if (pick(2) != 0) {
        work_cfg |= 1u << 8;
    }
    put_le16(&settings[11], work_cfg);
    icons |= (charge == 2 || charge == 3) ? 0x01 : 0x02;
    icons |= (uint8_t)((charge == 1 ? 0x01 : 0x02) << 2);
    icons |= (uint8_t)((ac_eco != 0 || dc_eco != 0 ? 0x01 : 0x02) << 4);
    icons |= (uint8_t)((work == 4 ? 0x01 : 0x02) << 6);
    settings[13] = icons;

    taskENTER_CRITICAL(&s_mux);
    memcpy(s_rand80, realtime, sizeof(realtime));
    memcpy(s_rand81, settings, sizeof(settings));
    s_rand_valid = true;
    s_rand_tick = xTaskGetTickCount();
    taskEXIT_CRITICAL(&s_mux);
    ESP_LOGI(TAG, "未连接，随机 0x80/0x81：电量 %u，工作模式 %u", soc, work);
}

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
    bool renew;
    TickType_t now = xTaskGetTickCount();

    taskENTER_CRITICAL(&s_mux);
    renew = !s_connected && (!s_rand_valid || (now - s_rand_tick) >= pdMS_TO_TICKS(8000));
    taskEXIT_CRITICAL(&s_mux);
    if (renew) {
        fill_random();
    }

    taskENTER_CRITICAL(&s_mux);
    enabled = s_enabled;
    connected = s_connected;
    if (s_fast_until != 0 && now < s_fast_until) {
        record = FRAME_RECORD_BIND;
        memcpy(plain, s_plain85, sizeof(plain));
    } else {
        s_fast_until = 0;
        s_phase++;
        if (!connected) {
            if ((s_phase % 2) == 0) {
                record = FRAME_RECORD_SETTINGS;
                memcpy(plain, s_rand81, sizeof(plain));
            } else {
                memcpy(plain, s_rand80, sizeof(plain));
            }
        } else if (s_host_has81 && (s_phase % 2) == 0) {
            record = FRAME_RECORD_SETTINGS;
            memcpy(plain, s_host81, sizeof(plain));
        } else {
            memcpy(plain, s_host80, sizeof(plain));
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

    fill_random();
    frame_pack(packet, FRAME_RECORD_REALTIME, s_rand80, false);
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
    if (!connected) {
        s_rand_valid = false;
    }
    taskEXIT_CRITICAL(&s_mux);
    notify_task();
}

void adv_display_set_record(uint8_t record_type, const uint8_t plain[16])
{
    taskENTER_CRITICAL(&s_mux);
    if (record_type == FRAME_RECORD_SETTINGS) {
        memcpy(s_host81, plain, FRAME_PLAIN_LEN);
        s_host_has81 = true;
    } else {
        memcpy(s_host80, plain, FRAME_PLAIN_LEN);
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
