//! 前台轮询策略：worker 只轮询当前可见页面所需的数据。
//!
//! [`PollForeground`] 由 UI 线程经 [`crate::services::poll_sync`] 写入
//! [`SharedPollPolicy`]；worker 在每轮轮询前读取 [`effective_foreground`]。
//!
//! 连接刚就绪且策略仍为 [`PollForeground::None`]、同时 UI 在主页时，
//! [`ensure_dashboard_poll_if_idle`] 会自动切到仪表板轮询（不依赖 UI 定时器）。

use std::sync::{Arc, Mutex};

use log::info;
use tokio::sync::Notify;

use crate::ui::{AppPage, RegValueType};

/// UI 告诉 worker「此刻该轮询什么」。
#[derive(Clone, Debug, PartialEq)]
pub enum PollForeground {
    /// 非 Modbus 相关页（固件升级等）或未连接。
    None,
    /// 主页仪表板（功率 + 链路状态）。
    Dashboard,
    /// Modbus 查询页：仅当前激活标签内的查询项。
    ModbusQuery {
        tab_index: usize,
        slave_id: u8,
        items: Vec<QueryPollItemSpec>,
    },
    /// 设备配置页：常用映射或当前灵活分组。
    DeviceConfig {
        group_index: usize,
        builtin: bool,
        slave_id: u8,
        items: Vec<QueryPollItemSpec>,
    },
    /// 外部设备页：写 21000=1 取组网配件列表，并读电池包 6000 / 6100 / 6300。
    ExternalDevices,
    /// 故障告警页：当前故障/告警 + 历史日志。
    FaultAlarm,
}

/// 单个查询/配置项在轮询层的描述（与 Slint 模型解耦）。
#[derive(Clone, Debug, PartialEq)]
pub struct QueryPollItemSpec {
    pub item_index: usize,
    pub register_text: String,
    /// `None` 表示寄存器字符串无法解析，轮询时直接标记失败。
    pub protocol_address: Option<u16>,
    pub register_count: u16,
    pub value_type: RegValueType,
    pub scale: u32,
    /// 若为 Some，读回只取该 bit（设备配置常用项）。
    pub bit: Option<u8>,
}

#[derive(Clone)]
pub struct PollPolicy {
    pub foreground: PollForeground,
    /// UI 当前页面（worker 可读，用于连接后默认主页轮询）。
    pub ui_page: AppPage,
    /// OTA 传输中禁止普通 Modbus 轮询。
    pub ota_busy: bool,
    /// DispHost 没有 Modbus，连接期间不做探测和查询。
    pub modbus_disabled: bool,
    /// 换页 / OTA 结束时唤醒轮询任务，避免先空等一个周期。
    pub wake: Arc<Notify>,
}

impl Default for PollPolicy {
    fn default() -> Self {
        Self {
            foreground: PollForeground::None,
            ui_page: AppPage::Dashboard,
            ota_busy: false,
            modbus_disabled: false,
            wake: Arc::new(Notify::new()),
        }
    }
}

pub type SharedPollPolicy = Arc<Mutex<PollPolicy>>;

impl PollPolicy {
    pub fn new_shared() -> SharedPollPolicy {
        Arc::new(Mutex::new(Self::default()))
    }
}

/// 打断周期等待，立刻进入下一轮（或从握手等待中醒来）。
pub fn notify_poll(policy: &SharedPollPolicy) {
    if let Ok(p) = policy.lock() {
        p.wake.notify_one();
    }
}

/// 连接就绪且策略仍为「无」时，若 UI 在主页则立即启用主页轮询（不依赖 UI 定时器）。
pub fn ensure_dashboard_poll_if_idle(policy: &SharedPollPolicy) {
    let mut p = policy.lock().expect("poll policy lock");
    if p.ota_busy || p.modbus_disabled {
        return;
    }
    if p.foreground != PollForeground::None {
        return;
    }
    if p.ui_page == AppPage::Dashboard {
        info!(
            target: "ble_gui::poll",
            "连接就绪，UI 在主页，启用主页轮询",
        );
        p.foreground = PollForeground::Dashboard;
    }
}

/// 解析实际执行的轮询策略（`None` + 主页时回退为 Dashboard）。
pub fn effective_foreground(policy: &SharedPollPolicy) -> PollForeground {
    let p = policy.lock().expect("poll policy lock");
    if p.ota_busy || p.modbus_disabled {
        return PollForeground::None;
    }
    if p.foreground != PollForeground::None {
        return p.foreground.clone();
    }
    if p.ui_page == AppPage::Dashboard {
        return PollForeground::Dashboard;
    }
    PollForeground::None
}

/// 日志用：描述当前前台轮询目标。
pub fn describe_poll_foreground(f: &PollForeground) -> String {
    match f {
        PollForeground::None => "无（停止轮询）".into(),
        PollForeground::Dashboard => "主页 · 功率 + 链路状态".into(),
        PollForeground::ModbusQuery {
            tab_index,
            slave_id,
            items,
        } => describe_items("Modbus 查询", *tab_index, *slave_id, items),
        PollForeground::DeviceConfig {
            group_index,
            builtin,
            slave_id,
            items,
        } => {
            let kind = if *builtin {
                "设备配置·常用"
            } else {
                "设备配置·分组"
            };
            describe_items(kind, *group_index, *slave_id, items)
        }
        PollForeground::ExternalDevices => "外部设备 · 21000 列表 + 电池包".into(),
        PollForeground::FaultAlarm => "故障告警 · 当前故障 + 历史日志".into(),
    }
}

fn describe_items(label: &str, index: usize, slave_id: u8, items: &[QueryPollItemSpec]) -> String {
    if items.is_empty() {
        return format!("{label} · #{index} · 从站 {slave_id} · （无项）");
    }
    let regs: Vec<String> = items
        .iter()
        .map(|i| {
            let len = if i.register_count > 1 {
                format!("×{}", i.register_count)
            } else {
                String::new()
            };
            let bit = i.bit.map(|b| format!(".b{b}")).unwrap_or_default();
            if let Some(addr) = i.protocol_address {
                format!("{}→{addr}{bit}{len}", i.register_text)
            } else {
                format!("{}→?{bit}{len}", i.register_text)
            }
        })
        .collect();
    format!(
        "{label} · #{index} · 从站 {slave_id} · [{}]",
        regs.join(", ")
    )
}
