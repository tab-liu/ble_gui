#pragma once

#include <stdbool.h>
#include <stdint.h>

#define ADV_INST_DISPLAY 1

void adv_display_task_start(void);
void adv_display_set_identity(const uint8_t addr[6]);
int adv_display_begin(uint8_t own_addr_type);
void adv_display_set_connected(bool connected);
void adv_display_set_record(uint8_t record_type, const uint8_t plain[16]);
void adv_display_set_enabled(bool enabled);
void adv_display_fast_cmd(uint8_t cmd);
void adv_display_status(uint8_t out[2]);
