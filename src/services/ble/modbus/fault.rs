//! 主控当前故障 / 告警，以及 3000 段历史日志。
//!
//! 当前值读 126～129（告警）和 133～138（故障），按 bit 对照便携储能定义，
//! 显示 E 编号和名称。历史日志先写 2028 选页，再读 3000～3026。
//! 编号规则对齐 `ref/comm`：故障序号 1～6、告警序号 7～10；50 段为配件记录。

/// 告警寄存器起点（WarnInformation1）。
pub const REG_WARN_START: u16 = 126;
pub const REG_WARN_COUNT: u16 = 4;

/// 故障寄存器起点（FaultInformation1）。
pub const REG_FAULT_START: u16 = 133;
pub const REG_FAULT_COUNT: u16 = 6;

/// 写此寄存器选择历史日志页（从 0 起）。
pub const REG_LOG_PAGE: u16 = 2028;
/// 历史日志区：总页数、当前页、5 条记录。
pub const REG_LOG_START: u16 = 3000;
pub const REG_LOG_COUNT: u16 = 27;
pub const LOG_PAGE_SIZE: usize = 5;

const HISTORY_INV_FAULT_START: u8 = 1;
const HISTORY_INV_WARN_START: u8 = 7;
const HISTORY_PACK_PROTECT_START: u8 = 50;
const HISTORY_PACK_FAULT_START: u8 = 52;

/// 一条已定义的故障或告警。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FaultDef {
    pub group: u8,
    pub bit: u8,
    pub code: &'static str,
    pub name: &'static str,
}

/// 当前已点亮的一项。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveFault {
    pub code: String,
    pub name: String,
    pub warning: bool,
}

/// 一条历史记录（可能含多个 bit）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryRecord {
    pub time_text: String,
    pub happened: bool,
    pub seq: u8,
    pub seq_text: String,
    pub detail: String,
}

/// 当前故障快照。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FaultLive {
    pub current_valid: bool,
    pub warn_raw: [u16; 4],
    pub fault_raw: [u16; 6],
    pub history_valid: bool,
    pub history_page: u16,
    pub history_total_pages: u16,
    pub history_current_page: u16,
    pub history: Vec<HistoryRecord>,
    /// 上次成功写入 2028 的页；换页后需要重写。
    pub history_page_written: Option<u16>,
}

impl FaultLive {
    pub fn active_faults(&self) -> Vec<ActiveFault> {
        decode_active(&self.fault_raw, FAULT_DEFS, false)
    }

    pub fn active_warnings(&self) -> Vec<ActiveFault> {
        decode_active(&self.warn_raw, WARN_DEFS, true)
    }

    pub fn fault_count(&self) -> usize {
        self.active_faults().len()
    }

    pub fn warning_count(&self) -> usize {
        self.active_warnings().len()
    }

    pub fn raw_fault_text(&self) -> String {
        format_raw("133～138", &self.fault_raw)
    }

    pub fn raw_warn_text(&self) -> String {
        format_raw("126～129", &self.warn_raw)
    }
}

/// 便携储能故障定义：133～138，编号 E001 起。
pub const FAULT_DEFS: &[FaultDef] = &[
    FaultDef {
        group: 0,
        bit: 0,
        code: "E001",
        name: "逆变器过载",
    },
    FaultDef {
        group: 0,
        bit: 1,
        code: "E002",
        name: "逆变器过温",
    },
    FaultDef {
        group: 0,
        bit: 2,
        code: "E003",
        name: "逆变器短路",
    },
    FaultDef {
        group: 0,
        bit: 3,
        code: "E004",
        name: "逆变输出故障",
    },
    FaultDef {
        group: 0,
        bit: 4,
        code: "E005",
        name: "LLC输出故障",
    },
    FaultDef {
        group: 0,
        bit: 5,
        code: "E006",
        name: "BUS过压",
    },
    FaultDef {
        group: 0,
        bit: 6,
        code: "E007",
        name: "BUS欠压",
    },
    FaultDef {
        group: 0,
        bit: 7,
        code: "E008",
        name: "硬件逆变过流",
    },
    FaultDef {
        group: 0,
        bit: 8,
        code: "E009",
        name: "硬件输入过流",
    },
    FaultDef {
        group: 0,
        bit: 9,
        code: "E010",
        name: "电池电压过高",
    },
    FaultDef {
        group: 0,
        bit: 10,
        code: "E011",
        name: "电池电压过低",
    },
    FaultDef {
        group: 0,
        bit: 11,
        code: "E012",
        name: "主继电器失效",
    },
    FaultDef {
        group: 0,
        bit: 12,
        code: "E013",
        name: "电网继电器失效",
    },
    FaultDef {
        group: 0,
        bit: 13,
        code: "E014",
        name: "零漂异常",
    },
    FaultDef {
        group: 0,
        bit: 14,
        code: "E015",
        name: "辅源故障",
    },
    FaultDef {
        group: 0,
        bit: 15,
        code: "E016",
        name: "风扇故障",
    },
    FaultDef {
        group: 1,
        bit: 0,
        code: "E017",
        name: "多主机错误",
    },
    FaultDef {
        group: 1,
        bit: 1,
        code: "E018",
        name: "缺相",
    },
    FaultDef {
        group: 1,
        bit: 2,
        code: "E019",
        name: "多机通信异常",
    },
    FaultDef {
        group: 1,
        bit: 3,
        code: "E020",
        name: "多机同步异常",
    },
    FaultDef {
        group: 1,
        bit: 4,
        code: "E021",
        name: "多机配置异常",
    },
    FaultDef {
        group: 1,
        bit: 5,
        code: "E022",
        name: "发电机电压异常",
    },
    FaultDef {
        group: 1,
        bit: 6,
        code: "E023",
        name: "系统初始化异常",
    },
    FaultDef {
        group: 1,
        bit: 7,
        code: "E024",
        name: "并机继电器故障",
    },
    FaultDef {
        group: 1,
        bit: 8,
        code: "E025",
        name: "电网输入过流",
    },
    FaultDef {
        group: 1,
        bit: 9,
        code: "E026",
        name: "整机过载",
    },
    FaultDef {
        group: 1,
        bit: 10,
        code: "E027",
        name: "DC输出过载",
    },
    FaultDef {
        group: 1,
        bit: 11,
        code: "E028",
        name: "逆变器低温",
    },
    FaultDef {
        group: 2,
        bit: 0,
        code: "E033",
        name: "PV1过压",
    },
    FaultDef {
        group: 2,
        bit: 1,
        code: "E034",
        name: "PV2过压",
    },
    FaultDef {
        group: 2,
        bit: 2,
        code: "E035",
        name: "PV3过压",
    },
    FaultDef {
        group: 2,
        bit: 3,
        code: "E036",
        name: "PV1过流",
    },
    FaultDef {
        group: 2,
        bit: 4,
        code: "E037",
        name: "PV2过流",
    },
    FaultDef {
        group: 2,
        bit: 5,
        code: "E038",
        name: "PV3过流",
    },
    FaultDef {
        group: 2,
        bit: 6,
        code: "E039",
        name: "PV1过温",
    },
    FaultDef {
        group: 2,
        bit: 7,
        code: "E040",
        name: "PV2过温",
    },
    FaultDef {
        group: 2,
        bit: 8,
        code: "E041",
        name: "PV3过温",
    },
    FaultDef {
        group: 2,
        bit: 9,
        code: "E042",
        name: "PV预充故障",
    },
    FaultDef {
        group: 2,
        bit: 10,
        code: "E043",
        name: "PV1硬件故障",
    },
    FaultDef {
        group: 2,
        bit: 11,
        code: "E044",
        name: "PV2硬件故障",
    },
    FaultDef {
        group: 2,
        bit: 12,
        code: "E045",
        name: "PV3硬件故障",
    },
    FaultDef {
        group: 3,
        bit: 0,
        code: "E049",
        name: "PV4过压",
    },
    FaultDef {
        group: 3,
        bit: 1,
        code: "E050",
        name: "PV4过流",
    },
    FaultDef {
        group: 3,
        bit: 2,
        code: "E051",
        name: "PV4过温",
    },
    FaultDef {
        group: 3,
        bit: 3,
        code: "E052",
        name: "PV4硬件故障",
    },
    FaultDef {
        group: 3,
        bit: 12,
        code: "E061",
        name: "PV严重高压",
    },
    FaultDef {
        group: 4,
        bit: 0,
        code: "E065",
        name: "DC输出短路",
    },
    FaultDef {
        group: 4,
        bit: 1,
        code: "E066",
        name: "DC输出过压",
    },
    FaultDef {
        group: 4,
        bit: 2,
        code: "E067",
        name: "DC输出过流",
    },
    FaultDef {
        group: 4,
        bit: 3,
        code: "E068",
        name: "DC输出过温",
    },
    FaultDef {
        group: 4,
        bit: 4,
        code: "E069",
        name: "DC输出故障",
    },
    FaultDef {
        group: 4,
        bit: 5,
        code: "E070",
        name: "电池组通讯故障",
    },
    FaultDef {
        group: 4,
        bit: 6,
        code: "E071",
        name: "逆变组通讯故障",
    },
    FaultDef {
        group: 4,
        bit: 7,
        code: "E072",
        name: "RTC错误",
    },
    FaultDef {
        group: 4,
        bit: 8,
        code: "E073",
        name: "EEPROM错误",
    },
    FaultDef {
        group: 4,
        bit: 9,
        code: "E074",
        name: "BMS系统故障",
    },
    FaultDef {
        group: 4,
        bit: 10,
        code: "E075",
        name: "控制器温度过高",
    },
    FaultDef {
        group: 4,
        bit: 11,
        code: "E076",
        name: "零漂异常(DSP)",
    },
    FaultDef {
        group: 4,
        bit: 12,
        code: "E077",
        name: "DC输出低温",
    },
    FaultDef {
        group: 4,
        bit: 15,
        code: "E080",
        name: "继电器频繁切换",
    },
];

/// 便携储能告警定义：126～129，编号 E113 起。
pub const WARN_DEFS: &[FaultDef] = &[
    FaultDef {
        group: 0,
        bit: 0,
        code: "E113",
        name: "电网电压过高",
    },
    FaultDef {
        group: 0,
        bit: 1,
        code: "E114",
        name: "电网电压过低",
    },
    FaultDef {
        group: 0,
        bit: 2,
        code: "E115",
        name: "电网频率过高",
    },
    FaultDef {
        group: 0,
        bit: 3,
        code: "E116",
        name: "电网频率过低",
    },
    FaultDef {
        group: 0,
        bit: 4,
        code: "E117",
        name: "电网振荡",
    },
    FaultDef {
        group: 0,
        bit: 5,
        code: "E118",
        name: "组网工作异常",
    },
    FaultDef {
        group: 0,
        bit: 6,
        code: "E119",
        name: "电网端口故障",
    },
    FaultDef {
        group: 0,
        bit: 7,
        code: "E120",
        name: "配件工作异常",
    },
    FaultDef {
        group: 0,
        bit: 8,
        code: "E121",
        name: "PV配置错误",
    },
    FaultDef {
        group: 1,
        bit: 0,
        code: "E129",
        name: "电池包通讯异常",
    },
    FaultDef {
        group: 1,
        bit: 1,
        code: "E130",
        name: "IOT通讯异常",
    },
    FaultDef {
        group: 1,
        bit: 10,
        code: "E139",
        name: "电池端口通信异常",
    },
    FaultDef {
        group: 1,
        bit: 11,
        code: "E140",
        name: "拉弧模块自检失败",
    },
    FaultDef {
        group: 1,
        bit: 12,
        code: "E141",
        name: "拉弧模块无通信",
    },
];

pub fn parse_current(warn: &[u16], fault: &[u16]) -> Option<([u16; 4], [u16; 6])> {
    if warn.len() < 4 || fault.len() < 6 {
        return None;
    }
    let mut warn_raw = [0u16; 4];
    let mut fault_raw = [0u16; 6];
    warn_raw.copy_from_slice(&warn[..4]);
    fault_raw.copy_from_slice(&fault[..6]);
    Some((warn_raw, fault_raw))
}

pub fn parse_history_block(regs: &[u16]) -> Option<(u16, u16, Vec<HistoryRecord>)> {
    if regs.len() < REG_LOG_COUNT as usize {
        return None;
    }
    let total_pages = regs[0];
    let current_page = regs[1];
    let mut records = Vec::new();
    for i in 0..LOG_PAGE_SIZE {
        let base = 2 + i * 5;
        if let Some(record) = parse_history_record(&regs[base..base + 5]) {
            records.push(record);
        }
    }
    Some((total_pages, current_page, records))
}

fn parse_history_record(regs: &[u16]) -> Option<HistoryRecord> {
    if regs.len() < 5 {
        return None;
    }
    if regs.iter().all(|v| *v == 0) {
        return None;
    }
    let (year, month, day, hour, min, sec) = decode_log_time(regs[0], regs[1], regs[2]);
    let (seq, happened) = decode_log_seq(regs[3]);
    let mask = regs[4];
    Some(HistoryRecord {
        time_text: format!("20{year:02}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02}"),
        happened,
        seq,
        seq_text: history_seq_text(seq),
        detail: decode_history_mask(seq, mask),
    })
}

fn decode_log_time(r0: u16, r1: u16, r2: u16) -> (u8, u8, u8, u8, u8, u8) {
    let year = (r0 >> 8) as u8;
    let month = (r0 & 0xFF) as u8;
    let day = (r1 >> 8) as u8;
    let hour = (r1 & 0xFF) as u8;
    let min = (r2 >> 8) as u8;
    let sec = (r2 & 0xFF) as u8;
    (year, month, day, hour, min, sec)
}

fn decode_log_seq(value: u16) -> (u8, bool) {
    let low = (value & 0xFF) as u8;
    let high = (value >> 8) as u8;
    if high <= 1 && (low == 0 || (1..=10).contains(&low) || (50..=55).contains(&low)) {
        (low, high != 0)
    } else if low <= 1 && (high == 0 || (1..=10).contains(&high) || (50..=55).contains(&high)) {
        (high, low != 0)
    } else {
        (low, high != 0)
    }
}

fn history_seq_text(seq: u8) -> String {
    match seq {
        1..=6 => format!("故障组 {seq}"),
        7..=10 => format!("告警组 {}", seq - 6),
        50..=51 => format!("配件保护 {}", seq - 49),
        52..=55 => format!("配件故障 {}", seq - 51),
        0 => "序号 0".into(),
        other => format!("序号 {other}"),
    }
}

fn decode_history_mask(seq: u8, mask: u16) -> String {
    if mask == 0 {
        return "无位图".into();
    }
    let defs = history_defs(seq);
    let group = history_group(seq);
    let mut parts = Vec::new();
    for bit in 0..16 {
        if mask & (1 << bit) == 0 {
            continue;
        }
        if let Some(def) = defs.iter().find(|d| d.group == group && d.bit == bit) {
            parts.push(format!("{} {}", def.code, def.name));
        } else {
            parts.push(format!("未定义 bit{bit}"));
        }
    }
    if parts.is_empty() {
        format!("代码 0x{mask:04X}")
    } else {
        parts.join("、")
    }
}

fn history_defs(seq: u8) -> &'static [FaultDef] {
    match seq {
        1..=6 => FAULT_DEFS,
        7..=10 => WARN_DEFS,
        _ => &[],
    }
}

fn history_group(seq: u8) -> u8 {
    match seq {
        1..=6 => seq - HISTORY_INV_FAULT_START,
        7..=10 => seq - HISTORY_INV_WARN_START,
        50..=51 => seq - HISTORY_PACK_PROTECT_START,
        52..=55 => seq - HISTORY_PACK_FAULT_START,
        _ => 0,
    }
}

fn decode_active(raw: &[u16], defs: &[FaultDef], warning: bool) -> Vec<ActiveFault> {
    let mut items = Vec::new();
    for (group, word) in raw.iter().copied().enumerate() {
        if word == 0 {
            continue;
        }
        for bit in 0..16 {
            if word & (1 << bit) == 0 {
                continue;
            }
            if let Some(def) = defs
                .iter()
                .find(|d| d.group as usize == group && d.bit == bit)
            {
                items.push(ActiveFault {
                    code: def.code.to_string(),
                    name: def.name.to_string(),
                    warning,
                });
            } else {
                let base = if warning {
                    REG_WARN_START
                } else {
                    REG_FAULT_START
                };
                items.push(ActiveFault {
                    code: format!("{}·{}", base + group as u16, bit),
                    name: "未定义位".into(),
                    warning,
                });
            }
        }
    }
    items
}

fn format_raw(label: &str, raw: &[u16]) -> String {
    let body = raw
        .iter()
        .map(|v| format!("{v:04X}"))
        .collect::<Vec<_>>()
        .join("  ");
    format!("RAW {label}: {body}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_known_fault_and_warn_bits() {
        let live = FaultLive {
            current_valid: true,
            fault_raw: [0b0000_0000_0000_0101, 0, 0, 0, 1 << 5, 0],
            warn_raw: [1, 1 << 1, 0, 0],
            ..FaultLive::default()
        };
        let faults = live.active_faults();
        assert_eq!(faults[0].code, "E001");
        assert_eq!(faults[1].code, "E003");
        assert_eq!(faults[2].code, "E070");
        let warns = live.active_warnings();
        assert_eq!(warns[0].code, "E113");
        assert_eq!(warns[1].code, "E130");
    }

    #[test]
    fn decode_newly_defined_fault_and_warn_bits() {
        let live = FaultLive {
            current_valid: true,
            fault_raw: [0, 0, 0, 1 << 12, 1 << 15, 0],
            warn_raw: [0, (1 << 10) | (1 << 11) | (1 << 12), 0, 0],
            ..FaultLive::default()
        };
        let faults = live.active_faults();
        assert_eq!(faults[0].code, "E061");
        assert_eq!(faults[0].name, "PV严重高压");
        assert_eq!(faults[1].code, "E080");
        assert_eq!(faults[1].name, "继电器频繁切换");
        let warns = live.active_warnings();
        assert_eq!(warns[0].code, "E139");
        assert_eq!(warns[1].code, "E140");
        assert_eq!(warns[2].code, "E141");
    }

    #[test]
    fn history_record_parses_time_seq_and_mask() {
        let mut regs = vec![0u16; 27];
        regs[0] = 2;
        regs[1] = 0;
        regs[2] = (26 << 8) | 12;
        regs[3] = (29 << 8) | 10;
        regs[4] = (22 << 8) | 8;
        regs[5] = 1; // seq 1，消失
        regs[6] = 0b0000_0000_0000_0001;
        let (total, page, records) = parse_history_block(&regs).unwrap();
        assert_eq!(total, 2);
        assert_eq!(page, 0);
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].time_text, "2026-12-29 10:22:08");
        assert_eq!(records[0].seq, 1);
        assert!(!records[0].happened);
        assert_eq!(records[0].detail, "E001 逆变器过载");
    }

    #[test]
    fn history_happened_uses_high_byte() {
        let mut regs = vec![0u16; 27];
        regs[2] = (26 << 8) | 1;
        regs[3] = (2 << 8) | 3;
        regs[4] = (4 << 8) | 5;
        regs[5] = (1 << 8) | 7; // happened, warn group 1
        regs[6] = 1; // E113
        let records = parse_history_block(&regs).unwrap().2;
        assert!(records[0].happened);
        assert_eq!(records[0].seq, 7);
        assert_eq!(records[0].detail, "E113 电网电压过高");
    }
}
