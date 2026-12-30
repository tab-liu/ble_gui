//! BLE 链路上的 Modbus RTU 辅助（帧构建、查询格式化、TLV、仪表解析）。
//!
//! | 子模块 | 内容 |
//! |--------|------|
//! | [`rtu`] | CRC、读/写保持寄存器帧、响应解析 |
//! | [`query`] | 地址记法、整数/浮点/字符串格式化与写入编码 |
//! | [`tlv`] | 组合读（写 21000）批量 TL |
//! | [`sub_devices`] | 21000 段组网配件列表 |
//! | [`dashboard`] | 主页 SOC@102 / 功率@140～147 / 2011～2012 |
//! | [`device_info`] | 1100～1130 机型 / SN / 软件版本 |
//! | [`device_config_builtin`] | 设备配置「常用」静态寄存器表 |
//! | [`wifi_provision`] | WiFi 配网寄存器与链路状态 |

mod dashboard;
mod device_config_builtin;
mod device_info;
mod fault;
mod pack;
mod query;
mod rtu;
mod sub_devices;
mod tlv;
mod wifi_provision;

pub use device_config_builtin::{
    BUILTIN_SETTINGS, BuiltinSettingDef, DEFAULT_SLAVE_ID as BUILTIN_CONFIG_SLAVE_ID,
    IOT_CLOUD_DNS_REGISTER, IOT_CLOUD_DNS_REGISTER_COUNT, RegisterFieldPatch,
    bind_option_standalone_only, bind_trigger_field, builtin_bind_supported, enum_index_for_value,
    is_parallel_ha1_device,
};

pub use dashboard::{
    DEFAULT_SLAVE_ID, MODBUS_TIMEOUT_MS, POLL_INTERVAL_MS, REG_AC_OUTPUT, REG_DC_OUTPUT,
    REG_POWER_COUNT, REG_POWER_START, REG_RUNTIME_COUNT, REG_RUNTIME_START, REG_SOC, REG_SOC_COUNT,
    charge_status_text, format_remain_minutes, format_tenth, merge_control_states, merge_runtime,
    parse_dashboard_soc_and_power,
};
pub use device_info::{
    REG_DEVICE_INFO_COUNT, REG_DEVICE_INFO_START, REG_IOT_IDENTITY_COUNT, REG_IOT_INFO_COUNT,
    REG_IOT_INFO_START, REG_WHOLE_DEVICE_COUNT, REG_WHOLE_DEVICE_START, format_iot_version_text,
    format_regs_hex, parse_ascii_regs, parse_device_info, parse_iot_identity,
    parse_iot_software_ver, parse_iot_type, parse_whole_device,
};
pub use fault::{
    ActiveFault, FaultLive, HistoryRecord, LOG_PAGE_SIZE, REG_FAULT_COUNT, REG_FAULT_START,
    REG_LOG_COUNT, REG_LOG_PAGE, REG_LOG_START, REG_WARN_COUNT, REG_WARN_START, parse_current,
    parse_history_block,
};
pub use pack::{
    PackDetail, PackLive, PackSelection, PackSummary, REG_PACK_CELL_COUNT, REG_PACK_CELL_START,
    REG_PACK_EACH_HEAD, REG_PACK_EACH_START, REG_PACK_EACH_TAIL, REG_PACK_EACH_TAIL_START,
    REG_PACK_SUM_COUNT, REG_PACK_SUM_START, apply_cell_block, cell_delta_text, detail_charge_text,
    expected_online_mask, format_capacity_ah, format_cell_volt, format_energy_wh, format_mask_ids,
    format_summary_current, format_summary_voltage, format_temp_c, is_battery_pack_type,
    pack_probe_matches, pack_protect_text, pack_relay_text, pack_remain_text,
    pack_route_candidates, pack_status1_text, parse_pack_detail, parse_pack_summary,
    summary_alarm_text, summary_charge_text, temp_range_text,
};
pub use query::{
    encode_write_value, format_query_value, integer_debug_hex, parse_register_address,
    parse_register_count, parse_scale, parse_value_type, stored_value_type, value_type_from_index,
    value_type_to_index,
};
pub use rtu::{
    build_read_holding, build_write_single, parse_read_holding, plain_modbus_frame_length,
};
pub use sub_devices::{apply_sub_device_report, parse_reg21000_report_frame, sn_type_name};
pub use tlv::{
    CoalescedTlRead, MODBUS_TLV_MAX_ITEMS_PER_BATCH, REG_21000, REG_IOT_STATUS, TlReadSpec,
    TlvPacketCollector, TlvReadResult, build_tlv_read_request, build_write_multiple,
    chunk_tl_batches, coalesce_contiguous_tl_reads, describe_tlv_units, iot_status_supports_tlv,
    is_fc10_write_ack, parse_tlv_read_units, parse_tlv_response_packet, tlv_batch_start_index,
    tlv_block_register_values, tlv_item_batch_index, tlv_register_values,
};
pub use wifi_provision::{
    REG_LINK_STATUS, REG_LINK_STATUS_BLOCK_COUNT, REG_LINK_STATUS_COUNT, REG_STA_IPV4,
    REG_STA_IPV4_COUNT, REG_STA_RSSI, REG_WIFI_DISCONNECT, REG_WIFI_ON_OFF, REG_WIFI_SSID_NOW,
    REG_WIFI_SSID_NOW_COUNT, REG_WIFI_STA_ENABLE, REG_WIFI_STA_PASSWORD,
    REG_WIFI_STA_PASSWORD_COUNT, REG_WIFI_STA_SSID, REG_WIFI_STA_SSID_COUNT,
    WIFI_PASSWORD_MAX_BYTES, WIFI_POLL_DISCONNECT, WIFI_POLL_LINK, WIFI_POLL_SSID_NOW,
    WIFI_POLL_STA_IP, WIFI_SSID_MAX_BYTES, disconnect_reason_text, is_wifi_poll_index,
    parse_disconnect_reason, parse_link_status, parse_link_status_regs, parse_sta_ipv4,
    parse_sta_ipv4_regs, parse_sta_rssi, rssi_quality_text, sta_enable_word,
};
