#include "ff00.h"

#include "esp_log.h"
#include "host/ble_hs.h"
#include "host/ble_hs_mbuf.h"
#include "host/ble_uuid.h"
#include "host_ota.h"
#include "os/os_mbuf.h"

static const char *TAG = "ff00";

static const ble_uuid16_t s_svc = BLE_UUID16_INIT(0xFF00);
static const ble_uuid16_t s_ff01 = BLE_UUID16_INIT(0xFF01);
static const ble_uuid16_t s_ff02 = BLE_UUID16_INIT(0xFF02);
static const ble_uuid16_t s_ff03 = BLE_UUID16_INIT(0xFF03);

static uint16_t s_ff01_handle;
static uint16_t s_conn = BLE_HS_CONN_HANDLE_NONE;

static int access_cb(uint16_t conn_handle, uint16_t attr_handle,
                     struct ble_gatt_access_ctxt *ctxt, void *arg);

static const struct ble_gatt_svc_def s_svcs[] = {
    {
        .type = BLE_GATT_SVC_TYPE_PRIMARY,
        .uuid = &s_svc.u,
        .characteristics = (struct ble_gatt_chr_def[]){
            {
                .uuid = &s_ff01.u,
                .access_cb = access_cb,
                .flags = BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_NOTIFY,
                .val_handle = &s_ff01_handle,
            },
            {
                .uuid = &s_ff02.u,
                .access_cb = access_cb,
                .flags = BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_WRITE | BLE_GATT_CHR_F_WRITE_NO_RSP,
            },
            {
                .uuid = &s_ff03.u,
                .access_cb = access_cb,
                .flags = BLE_GATT_CHR_F_READ | BLE_GATT_CHR_F_NOTIFY,
            },
            {0},
        },
    },
    {0},
};

static int access_cb(uint16_t conn_handle, uint16_t attr_handle,
                     struct ble_gatt_access_ctxt *ctxt, void *arg)
{
    uint8_t buf[256];
    uint16_t len;
    (void)conn_handle;
    (void)attr_handle;
    (void)arg;

    if (ctxt->op == BLE_GATT_ACCESS_OP_READ_CHR) {
        return 0;
    }
    if (ctxt->op != BLE_GATT_ACCESS_OP_WRITE_CHR) {
        return BLE_ATT_ERR_UNLIKELY;
    }
    len = OS_MBUF_PKTLEN(ctxt->om);
    if (len > sizeof(buf)) {
        return BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN;
    }
    if (len > 0 && ble_hs_mbuf_to_flat(ctxt->om, buf, len, &len) != 0) {
        return BLE_ATT_ERR_UNLIKELY;
    }
    host_ota_submit(buf, len);
    return 0;
}

int ff00_init(void)
{
    int rc = ble_gatts_count_cfg(s_svcs);
    if (rc != 0) {
        return rc;
    }
    rc = ble_gatts_add_svcs(s_svcs);
    if (rc != 0) {
        return rc;
    }
    ESP_LOGI(TAG, "已注册 FF00 / FF01 / FF02 / FF03");
    return 0;
}

void ff00_set_conn(uint16_t conn_handle)
{
    s_conn = conn_handle;
}

int ff00_notify(const uint8_t *data, uint16_t len)
{
    struct os_mbuf *om;
    int rc;

    if (s_conn == BLE_HS_CONN_HANDLE_NONE || s_ff01_handle == 0 || data == NULL || len == 0) {
        return BLE_HS_ENOTCONN;
    }
    om = ble_hs_mbuf_from_flat(data, len);
    if (om == NULL) {
        return BLE_HS_ENOMEM;
    }
    rc = ble_gatts_notify_custom(s_conn, s_ff01_handle, om);
    if (rc != 0) {
        ESP_LOGW(TAG, "FF01 通知失败 rc=%d len=%u", rc, len);
    }
    return rc;
}
