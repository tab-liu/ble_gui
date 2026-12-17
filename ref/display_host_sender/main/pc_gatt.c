#include "pc_gatt.h"

#include <string.h>

#include "adv_display.h"
#include "esp_log.h"
#include "frame.h"
#include "host/ble_hs.h"
#include "host/ble_hs_mbuf.h"
#include "host/ble_uuid.h"
#include "os/os_mbuf.h"
#include "services/gap/ble_svc_gap.h"
#include "services/gatt/ble_svc_gatt.h"

static const char *TAG = "pc_gatt";

static const ble_uuid128_t s_svc_uuid = BLE_UUID128_INIT(
    0x4d, 0x3c, 0x2b, 0x1a, 0x0e, 0x6d, 0x55, 0x9f,
    0x1d, 0x4c, 0x2e, 0x7a, 0x01, 0x00, 0x3c, 0x8b);
static const ble_uuid128_t s_mac_uuid = BLE_UUID128_INIT(
    0x4d, 0x3c, 0x2b, 0x1a, 0x0e, 0x6d, 0x55, 0x9f,
    0x1d, 0x4c, 0x2e, 0x7a, 0x02, 0x00, 0x3c, 0x8b);
static const ble_uuid128_t s_payload_uuid = BLE_UUID128_INIT(
    0x4d, 0x3c, 0x2b, 0x1a, 0x0e, 0x6d, 0x55, 0x9f,
    0x1d, 0x4c, 0x2e, 0x7a, 0x03, 0x00, 0x3c, 0x8b);
static const ble_uuid128_t s_ctrl_uuid = BLE_UUID128_INIT(
    0x4d, 0x3c, 0x2b, 0x1a, 0x0e, 0x6d, 0x55, 0x9f,
    0x1d, 0x4c, 0x2e, 0x7a, 0x04, 0x00, 0x3c, 0x8b);
static const ble_uuid128_t s_status_uuid = BLE_UUID128_INIT(
    0x4d, 0x3c, 0x2b, 0x1a, 0x0e, 0x6d, 0x55, 0x9f,
    0x1d, 0x4c, 0x2e, 0x7a, 0x05, 0x00, 0x3c, 0x8b);

static uint16_t s_mac_handle;
static uint16_t s_status_handle;
static uint16_t s_conn = BLE_HS_CONN_HANDLE_NONE;
static uint8_t s_addr[6];

static int access_cb(uint16_t conn_handle, uint16_t attr_handle,
                     struct ble_gatt_access_ctxt *ctxt, void *arg);

static const struct ble_gatt_svc_def s_svcs[] = {
    {
        .type = BLE_GATT_SVC_TYPE_PRIMARY,
        .uuid = &s_svc_uuid.u,
        .characteristics = (struct ble_gatt_chr_def[]){
            {
                .uuid = &s_mac_uuid.u,
                .access_cb = access_cb,
                .flags = BLE_GATT_CHR_F_READ,
                .val_handle = &s_mac_handle,
            },
            {
                .uuid = &s_payload_uuid.u,
                .access_cb = access_cb,
                .flags = BLE_GATT_CHR_F_WRITE,
            },
            {
                .uuid = &s_ctrl_uuid.u,
                .access_cb = access_cb,
                .flags = BLE_GATT_CHR_F_WRITE,
            },
            {
                .uuid = &s_status_uuid.u,
                .access_cb = access_cb,
                .flags = BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_NOTIFY,
                .val_handle = &s_status_handle,
            },
            {0},
        },
    },
    {0},
};

static int read_flat(struct os_mbuf *om, void *dst, uint16_t len)
{
    uint16_t got = 0;
    if (OS_MBUF_PKTLEN(om) != len) {
        return BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN;
    }
    if (ble_hs_mbuf_to_flat(om, dst, len, &got) != 0 || got != len) {
        return BLE_ATT_ERR_UNLIKELY;
    }
    return 0;
}

static int access_cb(uint16_t conn_handle, uint16_t attr_handle,
                     struct ble_gatt_access_ctxt *ctxt, void *arg)
{
    (void)conn_handle;
    (void)attr_handle;
    (void)arg;

    if (ble_uuid_cmp(ctxt->chr->uuid, &s_mac_uuid.u) == 0) {
        int rc = os_mbuf_append(ctxt->om, s_addr, sizeof(s_addr));
        return rc == 0 ? 0 : BLE_ATT_ERR_INSUFFICIENT_RES;
    }
    if (ble_uuid_cmp(ctxt->chr->uuid, &s_status_uuid.u) == 0) {
        uint8_t status[2];
        adv_display_status(status);
        int rc = os_mbuf_append(ctxt->om, status, sizeof(status));
        return rc == 0 ? 0 : BLE_ATT_ERR_INSUFFICIENT_RES;
    }
    if (ctxt->op != BLE_GATT_ACCESS_OP_WRITE_CHR) {
        return BLE_ATT_ERR_UNLIKELY;
    }
    if (ble_uuid_cmp(ctxt->chr->uuid, &s_payload_uuid.u) == 0) {
        uint8_t buf[1 + FRAME_PLAIN_LEN];
        int rc = read_flat(ctxt->om, buf, sizeof(buf));
        if (rc != 0) {
            return rc;
        }
        if (buf[0] != FRAME_RECORD_REALTIME && buf[0] != FRAME_RECORD_SETTINGS) {
            return BLE_ATT_ERR_UNLIKELY;
        }
        adv_display_set_record(buf[0], &buf[1]);
        ESP_LOGI(TAG, "收到 %02X 明文", buf[0]);
        return 0;
    }
    if (ble_uuid_cmp(ctxt->chr->uuid, &s_ctrl_uuid.u) == 0) {
        uint8_t buf[2];
        uint16_t len = OS_MBUF_PKTLEN(ctxt->om);
        uint16_t got = 0;
        if (len != 1 && len != 2) {
            return BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN;
        }
        if (ble_hs_mbuf_to_flat(ctxt->om, buf, len, &got) != 0 || got != len) {
            return BLE_ATT_ERR_UNLIKELY;
        }
        if (len == 1) {
            if (buf[0] == HOST_CTRL_START) {
                adv_display_set_enabled(true);
            } else if (buf[0] == HOST_CTRL_STOP) {
                adv_display_set_enabled(false);
            } else {
                return BLE_ATT_ERR_UNLIKELY;
            }
            return 0;
        }
        if (buf[0] != HOST_CTRL_FAST_PAIR || (buf[1] != 1 && buf[1] != 2)) {
            return BLE_ATT_ERR_UNLIKELY;
        }
        adv_display_fast_cmd(buf[1]);
        ESP_LOGI(TAG, "收到 85 命令 %u", buf[1]);
        return 0;
    }
    return BLE_ATT_ERR_UNLIKELY;
}

int pc_gatt_init(void)
{
    int rc;

    ble_svc_gap_init();
    ble_svc_gatt_init();
    rc = ble_gatts_count_cfg(s_svcs);
    if (rc != 0) {
        return rc;
    }
    return ble_gatts_add_svcs(s_svcs);
}

void pc_gatt_set_conn(uint16_t conn_handle)
{
    s_conn = conn_handle;
    pc_gatt_notify_status();
}

void pc_gatt_set_addr(const uint8_t addr[6])
{
    memcpy(s_addr, addr, sizeof(s_addr));
}

void pc_gatt_notify_status(void)
{
    uint8_t status[2];
    struct os_mbuf *om;

    if (s_conn == BLE_HS_CONN_HANDLE_NONE || s_status_handle == 0) {
        return;
    }
    adv_display_status(status);
    om = ble_hs_mbuf_from_flat(status, sizeof(status));
    if (om == NULL) {
        return;
    }
    ble_gatts_notify_custom(s_conn, s_status_handle, om);
}
