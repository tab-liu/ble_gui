#pragma once

#include <stdint.h>

/*
 * 上位机连上之后写这些特征。服务 UUID：
 *   8b3c0001-7a2e-4c1d-9f55-6d0e1a2b3c4d
 * 0002 读 6 字节地址，addr[0] 在前（和空口地址、配对数据同一顺序）
 * 0003 写 17 字节：0x80 或 0x81，再加 16 字节明文
 * 0004 写 1 字节：0x01 开始广播，0x02 停止
 *       写 2 字节：0x85 再加命令，1 绑定、2 解绑，广播 3 秒
 * 0005 读/通知 2 字节：bit0 正在广播，bit1 上位机已连接，bit2 快速配对中；第二字节是当前记录类型
 */

#define HOST_CTRL_START 0x01
#define HOST_CTRL_STOP 0x02
#define HOST_CTRL_FAST_PAIR 0x85

int pc_gatt_init(void);
void pc_gatt_set_addr(const uint8_t addr[6]);
void pc_gatt_set_conn(uint16_t conn_handle);
void pc_gatt_notify_status(void);
