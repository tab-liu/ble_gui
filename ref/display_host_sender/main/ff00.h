#pragma once

#include <stdint.h>

/* AP500 同款服务：FF01 通知，FF02 写入，FF03 通知。 */
int ff00_init(void);
void ff00_set_conn(uint16_t conn_handle);
int ff00_notify(const uint8_t *data, uint16_t len);
