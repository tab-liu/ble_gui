#pragma once

#include <stdint.h>

void host_ota_start(void);
void host_ota_submit(const uint8_t *data, uint16_t len);
void host_ota_on_disconnect(void);
