#include "link.h"

#include <string.h>

#include "adv_display.h"
#include "esp_log.h"
#include "ff00.h"
#include "host/ble_hs.h"
#include "host/ble_hs_mbuf.h"
#include "host/ble_store.h"
#include "host/util/util.h"
#include "host_ota.h"
#include "nimble/nimble_port.h"
#include "nimble/nimble_port_freertos.h"
#include "pc_gatt.h"
#include "services/gap/ble_svc_gap.h"
#include "store/config/ble_store_config.h"

#include "freertos/FreeRTOS.h"
#include "freertos/timers.h"

void ble_store_config_init(void);

#define ADV_INST_LINK 0

static const char *TAG = "display_link";
static int gap_event(struct ble_gap_event *event, void *arg);

static const uint8_t s_adv[] = {
    0x02, 0x01, 0x06,
    0x03, 0x03, 0x00, 0xFF,
    0x09, 0x09, 'D', 'i', 's', 'p', 'H', 'o', 's', 't',
};

static const uint8_t s_scan_rsp[] = {
    0x11, 0x07,
    0x4d, 0x3c, 0x2b, 0x1a, 0x0e, 0x6d, 0x55, 0x9f,
    0x1d, 0x4c, 0x2e, 0x7a, 0x01, 0x00, 0x3c, 0x8b,
};

static uint8_t s_own_addr_type = BLE_OWN_ADDR_PUBLIC;
static bool s_link_up;
static int s_link_connectable = -1;
static uint16_t s_conn_handle = BLE_HS_CONN_HANDLE_NONE;
static TimerHandle_t s_link_timer;

/* 监督超时 2 秒。电脑杀掉进程时往往不发断开，靠这条超时把旧链路清掉。 */
#define LINK_SUPERVISION_UNITS 200

static int start_link_adv(void);
static void link_down(void);

static void request_short_timeout(uint16_t conn_handle)
{
    struct ble_gap_upd_params params;
    int rc;

    memset(&params, 0, sizeof(params));
    params.itvl_min = 24;
    params.itvl_max = 40;
    params.latency = 0;
    params.supervision_timeout = LINK_SUPERVISION_UNITS;
    rc = ble_gap_update_params(conn_handle, &params);
    if (rc != 0 && rc != BLE_HS_EALREADY) {
        ESP_LOGW(TAG, "缩短链路超时失败 rc=%d", rc);
    }
}

static int start_link_adv(void)
{
    struct ble_gap_ext_adv_params params;
    struct os_mbuf *om;
    int connectable = s_link_up ? 0 : 1;
    int rc;

    if (ble_gap_ext_adv_active(ADV_INST_LINK)) {
        if (s_link_connectable == connectable) {
            return 0;
        }
        s_link_connectable = -1;
        rc = ble_gap_ext_adv_stop(ADV_INST_LINK);
        if (rc != 0 && rc != BLE_HS_EALREADY) {
            ESP_LOGE(TAG, "停止主机名广播失败 rc=%d", rc);
            return rc;
        }
    }
    if (ble_gap_ext_adv_active(ADV_INST_LINK) && s_link_connectable == connectable) {
        return 0;
    }

    memset(&params, 0, sizeof(params));
    params.connectable = connectable;
    params.scannable = 1;
    params.legacy_pdu = 1;
    params.own_addr_type = s_own_addr_type;
    params.sid = ADV_INST_LINK;
    params.primary_phy = BLE_HCI_LE_PHY_1M;
    params.secondary_phy = BLE_HCI_LE_PHY_1M;
    params.tx_power = 127;
    params.itvl_min = 0x00A0;
    params.itvl_max = 0x00A0;

    rc = ble_gap_ext_adv_configure(ADV_INST_LINK, &params, NULL, gap_event, NULL);
    if (rc != 0 && rc != BLE_HS_EALREADY) {
        ESP_LOGE(TAG, "配置连接广播失败 rc=%d", rc);
        return rc;
    }
    om = ble_hs_mbuf_from_flat(s_adv, sizeof(s_adv));
    if (om == NULL) {
        return BLE_HS_ENOMEM;
    }
    rc = ble_gap_ext_adv_set_data(ADV_INST_LINK, om);
    if (rc != 0) {
        ESP_LOGE(TAG, "写入连接广播失败 rc=%d", rc);
        return rc;
    }
    om = ble_hs_mbuf_from_flat(s_scan_rsp, sizeof(s_scan_rsp));
    if (om == NULL) {
        return BLE_HS_ENOMEM;
    }
    rc = ble_gap_ext_adv_rsp_set_data(ADV_INST_LINK, om);
    if (rc != 0) {
        ESP_LOGE(TAG, "写入扫描响应失败 rc=%d", rc);
        return rc;
    }
    rc = ble_gap_ext_adv_start(ADV_INST_LINK, 0, 0);
    if (rc != 0 && rc != BLE_HS_EALREADY) {
        ESP_LOGE(TAG, "启动连接广播失败 rc=%d", rc);
        return rc;
    }
    s_link_connectable = connectable;
    if (connectable) {
        ESP_LOGI(TAG, "主机名广播可连接");
    } else {
        ESP_LOGI(TAG, "已连接，主机名广播改为不可连接");
    }
    return 0;
}

static void link_down(void)
{
    bool was_up = s_link_up;

    s_link_up = false;
    s_conn_handle = BLE_HS_CONN_HANDLE_NONE;
    if (was_up) {
        adv_display_set_connected(false);
        pc_gatt_set_conn(BLE_HS_CONN_HANDLE_NONE);
        ff00_set_conn(BLE_HS_CONN_HANDLE_NONE);
        host_ota_on_disconnect();
    }
    start_link_adv();
}

static void link_watch(TimerHandle_t timer)
{
    struct ble_gap_conn_desc desc;

    (void)timer;
    if (!s_link_up) {
        return;
    }
    if (ble_gap_conn_find(s_conn_handle, &desc) == 0) {
        return;
    }
    ESP_LOGW(TAG, "旧连接已失效，恢复可连接广播");
    link_down();
}

static int gap_event(struct ble_gap_event *event, void *arg)
{
    (void)arg;
    switch (event->type) {
    case BLE_GAP_EVENT_CONNECT:
        if (event->connect.status == 0) {
            struct ble_gap_conn_desc desc;

            ESP_LOGI(TAG, "上位机已连接 handle=%d", event->connect.conn_handle);
            s_link_up = true;
            s_conn_handle = event->connect.conn_handle;
            adv_display_set_connected(true);
            pc_gatt_set_conn(event->connect.conn_handle);
            ff00_set_conn(event->connect.conn_handle);
            if (ble_gap_conn_find(s_conn_handle, &desc) == 0) {
                ESP_LOGI(TAG, "当前监督超时 %u ms", desc.supervision_timeout * 10);
            }
            request_short_timeout(s_conn_handle);
            start_link_adv();
        } else {
            ESP_LOGW(TAG, "连接失败 status=%d", event->connect.status);
            start_link_adv();
        }
        return 0;
    case BLE_GAP_EVENT_DISCONNECT:
        ESP_LOGI(TAG, "上位机已断开 reason=%d", event->disconnect.reason);
        link_down();
        return 0;
    case BLE_GAP_EVENT_CONN_UPDATE_REQ: {
        struct ble_gap_upd_params *self = event->conn_update_req.self_params;
        uint32_t min_units = ((uint32_t)(1 + self->latency) * self->itvl_max + 3) / 4;

        if (min_units < LINK_SUPERVISION_UNITS && self->supervision_timeout > LINK_SUPERVISION_UNITS) {
            self->supervision_timeout = LINK_SUPERVISION_UNITS;
        }
        return 0;
    }
    case BLE_GAP_EVENT_MTU:
        ESP_LOGI(TAG, "ATT MTU=%u", event->mtu.value);
        return 0;
    case BLE_GAP_EVENT_ADV_COMPLETE:
        if (event->adv_complete.instance == ADV_INST_LINK) {
            start_link_adv();
        }
        return 0;
    default:
        return 0;
    }
}

static void on_reset(int reason)
{
    ESP_LOGE(TAG, "协议栈复位 reason=%d", reason);
}

static void on_sync(void)
{
    uint8_t addr_type = 0;
    uint8_t addr[6];
    int rc = ble_hs_util_ensure_addr(0);
    if (rc != 0) {
        ESP_LOGE(TAG, "没有可用地址 rc=%d", rc);
        return;
    }
    rc = ble_hs_id_infer_auto(0, &addr_type);
    if (rc != 0 || ble_hs_id_copy_addr(addr_type, addr, NULL) != 0) {
        ESP_LOGE(TAG, "读取地址失败 rc=%d", rc);
        return;
    }
    if (addr_type != BLE_OWN_ADDR_PUBLIC) {
        ESP_LOGW(TAG, "当前身份地址不是公有地址 type=%u", addr_type);
    }
    ESP_LOGI(TAG, "本机地址 %02X:%02X:%02X:%02X:%02X:%02X",
             addr[5], addr[4], addr[3], addr[2], addr[1], addr[0]);
    s_own_addr_type = addr_type;
    adv_display_set_identity(addr);
    pc_gatt_set_addr(addr);

    rc = start_link_adv();
    if (rc != 0) {
        return;
    }
    rc = adv_display_begin(addr_type);
    if (rc != 0) {
        return;
    }
    ESP_LOGI(TAG, "可连接广播 DispHost 已启动");
}

static void host_task(void *param)
{
    (void)param;
    nimble_port_run();
    nimble_port_freertos_deinit();
}

void link_start(void)
{
    int rc = nimble_port_init();
    if (rc != 0) {
        ESP_LOGE(TAG, "NimBLE 初始化失败 rc=%d", rc);
        return;
    }
    ble_hs_cfg.reset_cb = on_reset;
    ble_hs_cfg.sync_cb = on_sync;
    ble_hs_cfg.store_status_cb = ble_store_util_status_rr;
    ble_hs_cfg.sm_bonding = 0;
    ble_hs_cfg.sm_mitm = 0;
    ble_hs_cfg.sm_sc = 0;

    rc = pc_gatt_init();
    if (rc != 0) {
        ESP_LOGE(TAG, "GATT 初始化失败 rc=%d", rc);
        return;
    }
    rc = ff00_init();
    if (rc != 0) {
        ESP_LOGE(TAG, "FF00 服务注册失败 rc=%d", rc);
        return;
    }
    host_ota_start();
    rc = ble_svc_gap_device_name_set("DispHost");
    if (rc != 0) {
        ESP_LOGE(TAG, "设置广播名失败 rc=%d", rc);
        return;
    }
    ble_store_config_init();
    adv_display_task_start();
    s_link_timer = xTimerCreate("link_watch", pdMS_TO_TICKS(500), pdTRUE, NULL, link_watch);
    if (s_link_timer == NULL || xTimerStart(s_link_timer, 0) != pdPASS) {
        ESP_LOGE(TAG, "链路监视定时器启动失败");
    }
    nimble_port_freertos_init(host_task);
}
