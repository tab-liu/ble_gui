//! 电池包寄存器：6000 汇总、6100 单包、6300 电芯。
//!
//! 单位以固件注释为准：电压/电流 0.1，电芯 0.001V，容量 0.001Ah，电量 1Wh。
//! `query.txt` 里 6000 段单位列有错位，这里不按那张表换算。
//! 单包路由对齐 Device Studio：先试 21000 从机地址，再试 PackID+1，且 6100 必须对上。

use crate::services::ble::modbus::{
    charge_status_text, format_remain_minutes, format_tenth, parse_ascii_regs,
};
use crate::services::firmware::header::format_software_name;
use crate::services::modbus::SubDevice;

pub const REG_PACK_SUM_START: u16 = 6000;
pub const REG_PACK_SUM_COUNT: u16 = 32;
pub const REG_PACK_EACH_START: u16 = 6100;
pub const REG_PACK_EACH_HEAD: u16 = 16;
pub const REG_PACK_EACH_TAIL_START: u16 = 6116;
pub const REG_PACK_EACH_TAIL: u16 = 61;
pub const REG_PACK_CELL_START: u16 = 6300;
pub const REG_PACK_CELL_COUNT: u16 = 22;

const SUM_ONLINE: usize = 2;
const SUM_VOLTAGE: usize = 3;
const SUM_CURRENT: usize = 4;
const SUM_SOC: usize = 5;
const SUM_SOH: usize = 6;
const SUM_TEMP: usize = 7;
const SUM_WORK: usize = 8;
const SUM_CHARGE: usize = 9;
const SUM_MAX_CHG_V: usize = 10;
const SUM_MAX_CHG_I: usize = 11;
const SUM_MAX_DSG_I: usize = 12;
const SUM_STATUS1: usize = 13;
const SUM_CAP_ONLINE: usize = 16;
const SUM_CHG_FULL: usize = 17;
const SUM_DSG_EMPTY: usize = 18;
const SUM_CHG_ENERGY: usize = 19;
const SUM_DSG_ENERGY: usize = 21;
const SUM_HEAT: usize = 28;
const SUM_ALARM1: usize = 29;
const SUM_ALARM2: usize = 30;

const EACH_TYPE: usize = 1;
const EACH_SN: usize = 7;
const EACH_VOLTAGE: usize = 11;
const EACH_CURRENT: usize = 12;
const EACH_SOC: usize = 13;
const EACH_SOH: usize = 14;
const EACH_TEMP: usize = 15;
const EACH_MIN_CELL: usize = 16;
const EACH_MAX_CELL: usize = 17;
const EACH_MIN_CELL_IDX: usize = 18;
const EACH_MAX_CELL_IDX: usize = 19;
const EACH_MIN_TEMP: usize = 20;
const EACH_MAX_TEMP: usize = 21;
const EACH_MIN_TEMP_IDX: usize = 22;
const EACH_MAX_TEMP_IDX: usize = 23;
const EACH_WORK: usize = 24;
const EACH_CHARGE: usize = 25;
const EACH_RELAY: usize = 28;
const EACH_CAPACITY: usize = 31;
const EACH_CHG_ENERGY: usize = 33;
const EACH_DSG_ENERGY: usize = 35;
const EACH_CYCLE: usize = 43;
const EACH_PROTECT: usize = 44;
const EACH_SYSERR: usize = 46;
const EACH_ALARM: usize = 49;
const EACH_CHG_FULL: usize = 50;
const EACH_DSG_EMPTY: usize = 51;
const EACH_CELL_CNT: usize = 52;
const EACH_NTC_CNT: usize = 53;
const EACH_SOFT_COUNT: usize = 73;
const EACH_SOFT_TYPE: usize = 74;
const EACH_SOFT_VER: usize = 75;

/// 6000 段电池汇总。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackSummary {
    pub pack_cnt: u16,
    pub online_mask: u16,
    pub cap_online_mask: u16,
    pub voltage_x10: i32,
    pub current_x10: i32,
    pub soc: i32,
    pub soh: i32,
    pub avg_temp: i32,
    pub work_status: u16,
    pub charge_status: u16,
    pub max_chg_voltage_x10: i32,
    pub max_chg_current_x10: i32,
    pub max_dsg_current_x10: i32,
    pub status1: u16,
    pub chg_full_min: i32,
    pub dsg_empty_min: i32,
    pub chg_energy_wh: u32,
    pub dsg_energy_wh: u32,
    pub heat_status: u16,
    pub alarm1: u16,
    pub alarm2: u16,
}

/// 6100 + 6300 单包详情。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackDetail {
    pub pack_id: u16,
    pub type_name: String,
    pub sn: u64,
    pub voltage_x10: i32,
    pub current_x10: i32,
    pub soc: i32,
    pub soh: i32,
    pub avg_temp: i32,
    pub min_cell_mv: u16,
    pub max_cell_mv: u16,
    pub min_cell_index: u16,
    pub max_cell_index: u16,
    pub min_temp: i32,
    pub max_temp: i32,
    pub min_temp_index: u16,
    pub max_temp_index: u16,
    pub work_status: u16,
    pub charge_status: u16,
    pub relay: u16,
    pub capacity_mah: u32,
    pub chg_energy_wh: u32,
    pub dsg_energy_wh: u32,
    pub cycle: u16,
    pub protect: u32,
    pub sys_err: [u16; 3],
    pub alarm: u16,
    pub chg_full_min: i32,
    pub dsg_empty_min: i32,
    pub cell_count: u16,
    pub ntc_count: u16,
    pub software_text: String,
    pub cells_mv: Vec<u16>,
    pub ntc_temps: Vec<i32>,
    pub route_slave: u8,
}

/// 当前打开的电池包。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackSelection {
    pub sn: u64,
    pub slave_addr: u8,
    pub dev_type: u16,
    pub type_name: String,
}

/// 外部设备页上的电池包实时状态。
#[derive(Clone, Debug, Default)]
pub struct PackLive {
    pub summary: PackSummary,
    pub summary_valid: bool,
    pub selected: Option<PackSelection>,
    pub detail: PackDetail,
    pub detail_valid: bool,
    pub detail_status: String,
    pub route_slave: Option<u8>,
}

impl PackSelection {
    pub fn from_device(dev: &SubDevice) -> Self {
        Self {
            sn: dev.sn,
            slave_addr: dev.slave_addr,
            dev_type: dev.dev_type,
            type_name: crate::services::ble::modbus::sn_type_name(dev.dev_type),
        }
    }
}

pub fn is_battery_pack_type(dev_type: u16) -> bool {
    (4000..=4999).contains(&dev_type)
}

pub fn parse_pack_summary(regs: &[u16]) -> Option<PackSummary> {
    if regs.len() < REG_PACK_SUM_COUNT as usize {
        return None;
    }
    Some(PackSummary {
        pack_cnt: regs[1],
        online_mask: regs[SUM_ONLINE],
        cap_online_mask: regs[SUM_CAP_ONLINE],
        voltage_x10: regs[SUM_VOLTAGE] as i32,
        current_x10: regs[SUM_CURRENT] as i16 as i32,
        soc: (regs[SUM_SOC] as i32).clamp(0, 100),
        soh: (regs[SUM_SOH] as i32).clamp(0, 100),
        avg_temp: regs[SUM_TEMP] as i16 as i32,
        work_status: regs[SUM_WORK],
        charge_status: regs[SUM_CHARGE],
        max_chg_voltage_x10: regs[SUM_MAX_CHG_V] as i32,
        max_chg_current_x10: regs[SUM_MAX_CHG_I] as i32,
        max_dsg_current_x10: regs[SUM_MAX_DSG_I] as i32,
        status1: regs[SUM_STATUS1],
        chg_full_min: regs[SUM_CHG_FULL] as i32,
        dsg_empty_min: regs[SUM_DSG_EMPTY] as i32,
        chg_energy_wh: combine_u32(regs[SUM_CHG_ENERGY], regs[SUM_CHG_ENERGY + 1]),
        dsg_energy_wh: combine_u32(regs[SUM_DSG_ENERGY], regs[SUM_DSG_ENERGY + 1]),
        heat_status: regs[SUM_HEAT],
        alarm1: regs[SUM_ALARM1],
        alarm2: regs[SUM_ALARM2],
    })
}

pub fn parse_pack_detail(
    each: &[u16],
    cells: Option<&[u16]>,
    route_slave: u8,
) -> Option<PackDetail> {
    if each.len() < 77 {
        return None;
    }
    let mut detail = PackDetail {
        pack_id: each[0],
        type_name: parse_ascii_regs(&each[EACH_TYPE..EACH_TYPE + 6]),
        sn: combine_u64(&each[EACH_SN..EACH_SN + 4]),
        voltage_x10: each[EACH_VOLTAGE] as i32,
        current_x10: each[EACH_CURRENT] as i16 as i32,
        soc: (each[EACH_SOC] as i32).clamp(0, 100),
        soh: (each[EACH_SOH] as i32).clamp(0, 100),
        avg_temp: each[EACH_TEMP] as i16 as i32,
        min_cell_mv: cell_millivolts(each[EACH_MIN_CELL]),
        max_cell_mv: cell_millivolts(each[EACH_MAX_CELL]),
        min_cell_index: each[EACH_MIN_CELL_IDX],
        max_cell_index: each[EACH_MAX_CELL_IDX],
        min_temp: each[EACH_MIN_TEMP] as i16 as i32,
        max_temp: each[EACH_MAX_TEMP] as i16 as i32,
        min_temp_index: each[EACH_MIN_TEMP_IDX],
        max_temp_index: each[EACH_MAX_TEMP_IDX],
        work_status: each[EACH_WORK],
        charge_status: each[EACH_CHARGE],
        relay: each[EACH_RELAY],
        capacity_mah: combine_u32(each[EACH_CAPACITY], each[EACH_CAPACITY + 1]),
        chg_energy_wh: combine_u32(each[EACH_CHG_ENERGY], each[EACH_CHG_ENERGY + 1]),
        dsg_energy_wh: combine_u32(each[EACH_DSG_ENERGY], each[EACH_DSG_ENERGY + 1]),
        cycle: each[EACH_CYCLE],
        protect: combine_u32(each[EACH_PROTECT], each[EACH_PROTECT + 1]),
        sys_err: [
            each[EACH_SYSERR],
            each[EACH_SYSERR + 1],
            each[EACH_SYSERR + 2],
        ],
        alarm: each[EACH_ALARM],
        chg_full_min: each[EACH_CHG_FULL] as i32,
        dsg_empty_min: each[EACH_DSG_EMPTY] as i32,
        cell_count: each[EACH_CELL_CNT],
        ntc_count: each[EACH_NTC_CNT],
        software_text: pack_software_text(each),
        cells_mv: Vec::new(),
        ntc_temps: Vec::new(),
        route_slave,
    };
    if let Some(block) = cells {
        apply_cell_block(&mut detail, block);
    }
    Some(detail)
}

pub fn apply_cell_block(detail: &mut PackDetail, cells: &[u16]) {
    if cells.len() < 2 {
        return;
    }
    let cell_count = (cells[0] as usize).min(16);
    let ntc_count = (cells[1] as usize).min(16);
    detail.cell_count = cells[0];
    detail.ntc_count = cells[1];
    detail.cells_mv = cells
        .iter()
        .skip(2)
        .take(cell_count)
        .map(|raw| cell_millivolts(*raw))
        .collect();
    let ntc_start = 2 + 16;
    if cells.len() > ntc_start {
        let mut temps = Vec::new();
        for raw in cells.iter().skip(ntc_start) {
            temps.push((*raw as u8) as i8 as i32);
            temps.push(((*raw >> 8) as u8) as i8 as i32);
            if temps.len() >= ntc_count {
                break;
            }
        }
        temps.truncate(ntc_count);
        detail.ntc_temps = temps;
    }
}

pub fn pack_probe_matches(probe: &[u16], selected: &PackSelection, online_mask: u16) -> bool {
    if probe.len() < 11 {
        return false;
    }
    let pack_id = probe[0];
    let sn = combine_u64(&probe[7..11]);
    if selected.sn != 0 && sn != 0 {
        return sn == selected.sn;
    }
    if online_mask != 0 {
        return pack_id < 16 && online_mask & (1 << pack_id) != 0;
    }
    pack_id < 16
}

pub fn pack_route_candidates(
    selected: &PackSelection,
    summary: &PackSummary,
    cached: Option<u8>,
) -> Vec<u8> {
    let mut out = Vec::new();
    push_slave(&mut out, cached.unwrap_or(0), cached.is_some());
    push_slave(&mut out, selected.slave_addr, true);
    let mask = if summary.online_mask != 0 {
        summary.online_mask
    } else {
        summary.cap_online_mask
    };
    for bit in 0..16u8 {
        if mask & (1 << bit) != 0 {
            push_slave(&mut out, bit + 1, true);
        }
    }
    for slave in 1..=16u8 {
        push_slave(&mut out, slave, true);
    }
    push_slave(&mut out, 0, true);
    out
}

pub fn expected_online_mask(summary: &PackSummary) -> u16 {
    if summary.online_mask != 0 {
        summary.online_mask
    } else {
        summary.cap_online_mask
    }
}

pub fn pack_work_status_text(status: u16) -> &'static str {
    match status {
        0x00 => "初始化",
        0x11 => "待机",
        0x22 => "运行",
        0x33 => "关机",
        0x44 => "自检",
        _ => "未知",
    }
}

pub fn format_cell_volt(mv: u16) -> String {
    format!("{}.{:03} V", mv / 1000, mv % 1000)
}

pub fn format_temp_c(value: i32) -> String {
    format!("{value} ℃")
}

pub fn format_capacity_ah(mah: u32) -> String {
    format!("{}.{:03} Ah", mah / 1000, mah % 1000)
}

pub fn format_energy_wh(wh: u32) -> String {
    if wh >= 1000 {
        format!("{}.{} kWh", wh / 1000, (wh % 1000) / 100)
    } else {
        format!("{wh} Wh")
    }
}

pub fn format_mask_ids(mask: u16) -> String {
    let ids: Vec<String> = (0..16)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| bit.to_string())
        .collect();
    if ids.is_empty() {
        "无".into()
    } else {
        ids.join("、")
    }
}

pub fn pack_remain_text(charge_status: u16, chg_full_min: i32, dsg_empty_min: i32) -> String {
    match charge_status {
        1 => format!("充满 {}", format_remain_minutes(chg_full_min)),
        2 => format!("放空 {}", format_remain_minutes(dsg_empty_min)),
        _ => "—".into(),
    }
}

pub fn pack_status1_text(status: u16) -> String {
    let mut parts = Vec::new();
    if status & (1 << 0) != 0 {
        parts.push("允许充电");
    }
    if status & (1 << 1) != 0 {
        parts.push("允许放电");
    }
    if status & (1 << 2) != 0 {
        parts.push("紧急补电");
    }
    if status & (1 << 3) != 0 {
        parts.push("充电保护");
    }
    if status & (1 << 4) != 0 {
        parts.push("放电保护");
    }
    if status & (1 << 5) != 0 {
        parts.push("系统故障");
    }
    if status & (1 << 6) != 0 {
        parts.push("加热");
    }
    if status & (1 << 7) != 0 {
        parts.push("均衡");
    }
    if parts.is_empty() {
        "—".into()
    } else {
        parts.join(" · ")
    }
}

pub fn pack_relay_text(relay: u16) -> String {
    format!(
        "主继电器 {} · 预充 {} · 加热 {}",
        relay_pair_text(relay, 0),
        relay_pair_text(relay, 2),
        relay_pair_text(relay, 4)
    )
}

pub fn pack_protect_text(detail: &PackDetail) -> String {
    let mut parts = protect_bit_names(detail.protect);
    if detail.sys_err.iter().any(|v| *v != 0) {
        parts.push(format!(
            "故障 {:04X} {:04X} {:04X}",
            detail.sys_err[0], detail.sys_err[1], detail.sys_err[2]
        ));
    }
    if detail.alarm != 0 {
        parts.push(format!("告警 {:04X}", detail.alarm));
    }
    if parts.is_empty() {
        "正常".into()
    } else {
        parts.join(" · ")
    }
}

pub fn summary_alarm_text(summary: &PackSummary) -> String {
    if summary.alarm1 == 0 && summary.alarm2 == 0 && summary.status1 & (1 << 5) == 0 {
        "正常".into()
    } else {
        format!(
            "告警 {:04X}/{:04X} · {}",
            summary.alarm1,
            summary.alarm2,
            pack_status1_text(summary.status1)
        )
    }
}

pub fn cell_delta_text(detail: &PackDetail) -> String {
    if detail.max_cell_mv >= detail.min_cell_mv && detail.max_cell_mv > 0 {
        let delta = detail.max_cell_mv - detail.min_cell_mv;
        format!(
            "{} ~ {} · 压差 {} mV · #{} / #{}",
            format_cell_volt(detail.min_cell_mv),
            format_cell_volt(detail.max_cell_mv),
            delta,
            detail.min_cell_index,
            detail.max_cell_index
        )
    } else {
        "—".into()
    }
}

pub fn temp_range_text(detail: &PackDetail) -> String {
    format!(
        "{} ~ {} · #{} / #{}",
        format_temp_c(detail.min_temp),
        format_temp_c(detail.max_temp),
        detail.min_temp_index,
        detail.max_temp_index
    )
}

fn pack_software_text(each: &[u16]) -> String {
    if each.len() <= EACH_SOFT_VER {
        return "—".into();
    }
    let count = each[EACH_SOFT_COUNT];
    let type_code = each[EACH_SOFT_TYPE];
    let version = combine_u32(each[EACH_SOFT_VER], each[EACH_SOFT_VER + 1]);
    if type_code == 0 && version == 0 {
        return if count == 0 {
            "—".into()
        } else {
            format!("{count} 组")
        };
    }
    let name = format_software_name(type_code, version);
    if count > 1 {
        format!("{name} {version} · {count} 组")
    } else {
        format!("{name} {version}")
    }
}

fn protect_bit_names(protect: u32) -> Vec<String> {
    const NAMES: &[(u32, &str)] = &[
        (0, "总压过压"),
        (2, "充电过流1"),
        (3, "充电过流2"),
        (4, "充电过流3"),
        (5, "充电过温"),
        (6, "充电低温"),
        (7, "单节过压"),
        (8, "高电荷"),
        (16, "总压欠压"),
        (18, "放电过流1"),
        (19, "放电过流2"),
        (20, "放电过流3"),
        (21, "放电过温"),
        (22, "放电低温"),
        (23, "单节欠压"),
    ];
    NAMES
        .iter()
        .filter(|(bit, _)| protect & (1 << bit) != 0)
        .map(|(_, name)| (*name).to_string())
        .collect()
}

fn relay_pair_text(relay: u16, shift: u16) -> &'static str {
    match (relay >> shift) & 0b11 {
        0 => "断开",
        1 => "闭合",
        _ => "动作中",
    }
}

fn cell_millivolts(raw: u16) -> u16 {
    raw & 0x3FFF
}

fn combine_u32(low: u16, high: u16) -> u32 {
    u32::from(low) | (u32::from(high) << 16)
}

fn combine_u64(words: &[u16]) -> u64 {
    words
        .iter()
        .enumerate()
        .fold(0u64, |acc, (i, &w)| acc | ((w as u64) << (16 * i)))
}

fn push_slave(out: &mut Vec<u8>, slave: u8, allow_zero: bool) {
    if slave == 0 && !allow_zero {
        return;
    }
    if !out.contains(&slave) {
        out.push(slave);
    }
}

pub fn summary_charge_text(summary: &PackSummary) -> String {
    format!(
        "{} · {}",
        charge_status_text(summary.charge_status as i32),
        pack_work_status_text(summary.work_status)
    )
}

pub fn detail_charge_text(detail: &PackDetail) -> String {
    format!(
        "{} · {}",
        charge_status_text(detail.charge_status as i32),
        pack_work_status_text(detail.work_status)
    )
}

pub fn format_summary_current(summary: &PackSummary) -> String {
    format_tenth(summary.current_x10, "A")
}

pub fn format_summary_voltage(summary: &PackSummary) -> String {
    format_tenth(summary.voltage_x10, "V")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_summary_signed_current_and_masks() {
        let mut regs = vec![0u16; 32];
        regs[1] = 2;
        regs[2] = 0b0101;
        regs[3] = 512;
        regs[4] = 0xFFF6;
        regs[5] = 77;
        regs[6] = 98;
        regs[7] = 26;
        regs[9] = 1;
        regs[16] = 0b0001;
        regs[17] = 90;
        let sum = parse_pack_summary(&regs).unwrap();
        assert_eq!(sum.pack_cnt, 2);
        assert_eq!(sum.online_mask, 0b0101);
        assert_eq!(sum.voltage_x10, 512);
        assert_eq!(sum.current_x10, -10);
        assert_eq!(sum.soc, 77);
        assert_eq!(format_mask_ids(sum.online_mask), "0、2");
        assert_eq!(format_summary_voltage(&sum), "51.2 V");
        assert_eq!(format_summary_current(&sum), "-1.0 A");
    }

    #[test]
    fn parse_detail_identity_and_cells() {
        let mut each = vec![0u16; 77];
        each[0] = 1;
        each[1] = u16::from(b'B') | (u16::from(b'3') << 8);
        each[2] = u16::from(b'0') | (u16::from(b'0') << 8);
        each[7] = 0x1111;
        each[8] = 0x2222;
        each[11] = 512;
        each[12] = 15;
        each[13] = 80;
        each[16] = 3280;
        each[17] = 3310;
        each[18] = 2;
        each[19] = 7;
        let mut cells = vec![0u16; 22];
        cells[0] = 2;
        cells[1] = 2;
        cells[2] = 3280;
        cells[3] = 3310;
        cells[18] = 25 | (26 << 8);
        let detail = parse_pack_detail(&each, Some(&cells), 2).unwrap();
        assert_eq!(detail.pack_id, 1);
        assert_eq!(detail.type_name, "B300");
        assert_eq!(detail.sn, 0x2222_1111);
        assert_eq!(detail.cells_mv, vec![3280, 3310]);
        assert_eq!(detail.ntc_temps, vec![25, 26]);
        assert_eq!(format_cell_volt(3285), "3.285 V");
        assert_eq!(cell_delta_text(&detail).contains("30 mV"), true);
    }

    #[test]
    fn probe_matches_sn_before_pack_id() {
        let mut probe = vec![0u16; 16];
        probe[0] = 3;
        probe[7] = 9;
        let selected = PackSelection {
            sn: 9,
            slave_addr: 4,
            dev_type: 4005,
            type_name: "B300".into(),
        };
        assert!(pack_probe_matches(&probe, &selected, 0b0001));
        probe[7] = 8;
        assert!(!pack_probe_matches(&probe, &selected, 0b1000));
    }

    #[test]
    fn route_prefers_cache_then_21000_slave() {
        let selected = PackSelection {
            sn: 1,
            slave_addr: 5,
            dev_type: 4005,
            type_name: "B300".into(),
        };
        let summary = PackSummary {
            online_mask: 0b0010,
            ..PackSummary::default()
        };
        let routes = pack_route_candidates(&selected, &summary, Some(7));
        assert_eq!(routes[0], 7);
        assert_eq!(routes[1], 5);
        assert!(routes.contains(&3));
    }

    #[test]
    fn route_tries_summary_slave_zero_first() {
        let selected = PackSelection {
            sn: 0,
            slave_addr: 0,
            dev_type: 4000,
            type_name: "电池包".into(),
        };
        let routes = pack_route_candidates(&selected, &PackSummary::default(), None);
        assert_eq!(routes[0], 0);
    }
}
