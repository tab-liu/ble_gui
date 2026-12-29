//! 主页仪表板寄存器映射（对齐 ref/tool：SOC@102，功率@140～147，开关@2011/2012）。
//!
//! 运行态一次读 100～105：总压、总流、SOC、充放电、充满/放空剩余时间。

use crate::services::modbus::DashboardData;

/// 100～105：电压、电流、SOC、充电状态、充满/放空剩余分钟。
pub const REG_RUNTIME_START: u16 = 100;
pub const REG_RUNTIME_COUNT: u16 = 6;
pub const REG_SOC: u16 = 102;
pub const REG_SOC_COUNT: u16 = 1;

/// DC/AC 输出、PV 输入、AC 输入：各 2 个寄存器（低字在前）。
pub const REG_POWER_START: u16 = 140;
pub const REG_POWER_COUNT: u16 = 8;

pub const REG_AC_OUTPUT: u16 = 2011;
pub const REG_DC_OUTPUT: u16 = 2012;

pub const DEFAULT_SLAVE_ID: u8 = 0;
pub const POLL_INTERVAL_MS: u64 = 2000;
/// 常规 FC03/写应答超时（健康 RTT 通常 ≪1s；略低于轮询间隔以便尽快失败）。
pub const MODBUS_TIMEOUT_MS: u64 = 1000;

/// SOC（102）+ 功率段 140～147（8 个寄存器）。
pub fn parse_dashboard_soc_and_power(soc: u16, power: &[u16]) -> Option<DashboardData> {
    if power.len() < 8 {
        return None;
    }
    Some(DashboardData {
        soc: (soc as i32).clamp(0, 100),
        dc_output_w: combine_u32(power[0], power[1]) as i32,
        ac_output_w: combine_u32(power[2], power[3]) as i32,
        pv_input_w: combine_u32(power[4], power[5]) as i32,
        ac_input_w: combine_i32(power[6], power[7]),
        data_valid: true,
        ac_output_on: false,
        dc_output_on: false,
        voltage_x10: -1,
        current_x10: 0,
        charge_status: -1,
        chg_full_min: -1,
        dsg_empty_min: -1,
        runtime_valid: false,
    })
}

/// 解析 100～105。电压/电流精度 0.1；电流按有符号 16 位。
pub fn merge_runtime(data: &mut DashboardData, runtime: &[u16]) {
    if runtime.len() < 6 {
        return;
    }
    data.voltage_x10 = runtime[0] as i32;
    data.current_x10 = runtime[1] as i16 as i32;
    data.soc = (runtime[2] as i32).clamp(0, 100);
    data.charge_status = runtime[3] as i32;
    data.chg_full_min = runtime[4] as i32;
    data.dsg_empty_min = runtime[5] as i32;
    data.runtime_valid = true;
}

pub fn merge_control_states(data: &mut DashboardData, ac_on: bool, dc_on: bool) {
    data.ac_output_on = ac_on;
    data.dc_output_on = dc_on;
}

pub fn charge_status_text(status: i32) -> &'static str {
    match status {
        1 => "充电中",
        2 => "放电中",
        0 => "空闲",
        _ => "未知",
    }
}

pub fn format_tenth(value_x10: i32, unit: &str) -> String {
    let sign = if value_x10 < 0 { "-" } else { "" };
    let abs = value_x10.unsigned_abs();
    format!("{sign}{}.{} {unit}", abs / 10, abs % 10)
}

pub fn format_remain_minutes(minutes: i32) -> String {
    if minutes < 0 {
        return "—".into();
    }
    if minutes >= 60 {
        format!("{}小时{}分", minutes / 60, minutes % 60)
    } else {
        format!("{minutes} 分钟")
    }
}

/// 两个连续 u16 拼成 u32：Modbus 低地址寄存器为低 16 位（对齐 C# CombineUInt32）。
fn combine_u32(low: u16, high: u16) -> u32 {
    (low as u32) | ((high as u32) << 16)
}

fn combine_i32(low: u16, high: u16) -> i32 {
    combine_u32(low, high) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combine_u32_low_word_first() {
        assert_eq!(combine_i32(2089, 0), 2089);
        assert_eq!(combine_u32(0x1234, 0x5678), 0x5678_1234);
    }

    #[test]
    fn parse_from_soc_and_power_block() {
        let power = [10u16, 0, 20, 0, 30, 0, 2089, 0];
        let dash = parse_dashboard_soc_and_power(91, &power).unwrap();
        assert_eq!(dash.soc, 91);
        assert_eq!(dash.dc_output_w, 10);
        assert_eq!(dash.ac_output_w, 20);
        assert_eq!(dash.pv_input_w, 30);
        assert_eq!(dash.ac_input_w, 2089);
    }

    #[test]
    fn merge_runtime_signed_current() {
        let mut dash = parse_dashboard_soc_and_power(50, &[0; 8]).unwrap();
        merge_runtime(&mut dash, &[512, 0xFFF6, 77, 1, 90, 0]);
        assert_eq!(dash.voltage_x10, 512);
        assert_eq!(dash.current_x10, -10);
        assert_eq!(dash.soc, 77);
        assert_eq!(dash.charge_status, 1);
        assert_eq!(dash.chg_full_min, 90);
        assert!(dash.runtime_valid);
        assert_eq!(format_tenth(512, "V"), "51.2 V");
        assert_eq!(format_tenth(-10, "A"), "-1.0 A");
        assert_eq!(format_remain_minutes(90), "1小时30分");
    }
}
