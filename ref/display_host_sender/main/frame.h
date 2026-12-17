#pragma once

#include <stdbool.h>
#include <stdint.h>

#define FRAME_ADV_LEN 31
#define FRAME_PLAIN_LEN 16

#define FRAME_RECORD_REALTIME 0x80
#define FRAME_RECORD_SETTINGS 0x81
#define FRAME_RECORD_BIND 0x85

/* 未连接 0x02F0，上位机已连接 0x82F0。屏幕不看这个字段，和 AP500 保持一致。 */
void frame_pack(uint8_t out[FRAME_ADV_LEN], uint8_t record_type,
                const uint8_t plain[FRAME_PLAIN_LEN], bool phone_connected);
