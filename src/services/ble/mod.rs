//! 蓝牙连接服务：同步 UI 接口 + Tokio/btleplug 后台 worker。
//!
//! # 分层
//!
//! ```text
//! BleService (本模块，UI 线程 API)
//!     │  UnboundedSender<BleCommand>
//!     ▼
//! worker::worker_main          —— 扫描 / 连接 / 会话生命周期
//!     ├── protocol             —— 握手、业务加密封装
//!     ├── crypto               —— AES / ECDH 密钥
//!     ├── transport            —— GATT 写队列、粘包拆帧
//!     ├── poll_policy          —— 「当前该轮询什么」
//!     ├── poll_executor        —— 按策略读寄存器，写 query_live
//!     ├── ota                  —— OTA Start + XMODEM-1K
//!     └── modbus::*            —— RTU / TLV / 仪表解析 / 常用配置映射
//! ```
//!
//! # 使用注意
//!
//! - UI 只调用 [`BleService`] 的方法，不要直接碰 worker。
//! - 连接态与扫描列表通过 [`shared_state`](BleService::shared_state) 快照读取。
//! - 切换页面后务必 [`set_poll_foreground`](BleService::set_poll_foreground)
//!   （通常由 [`crate::services::poll_sync`] 完成）。
//! - Windows：Connect 不要先 StopScan；GATT 失败会重试。`conn_opt` 尽量把间隔压到 ~15ms。

/// DispHost 屏幕服务上的一次操作。
pub enum DisplayHostOp {
    ReadMac,
    WriteRecord {
        kind: u8,
        plain: [u8; 16],
    },
    Control(u8),
    /// 控制特征两字节：`0x85` 加命令，1 绑定，2 解绑。
    FastMatch(u8),
}

/// [`DisplayHostOp`] 的结果。
pub enum DisplayHostReply {
    Mac([u8; 6]),
    Ack,
}

mod conn_opt;
mod crypto;
mod http_ota;
mod link_log;
pub mod modbus;
mod ota;
mod poll;
mod poll_executor;
mod poll_policy;
mod protocol;
mod radio;
pub(crate) mod runtime;
mod state;
mod target;
mod transport;
mod uuids;
mod win_name;
mod worker;

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use tokio::sync::mpsc::UnboundedSender;

use crate::services::firmware::{HttpOtaJob, OtaJob, SharedOtaLive};
use crate::services::modbus::{SharedModbusLive, SharedQueryPollLive};

use runtime::TokioRuntime;
use state::{BleInner, LinkPhase, SharedBleState};
use worker::{BleCommand, worker_main};

pub use crate::ui::AppPage;
pub use modbus::{REG_AC_OUTPUT, REG_DC_OUTPUT};
pub use poll_policy::{
    PollForeground, QueryPollItemSpec, ensure_dashboard_poll_if_idle, notify_poll,
};
pub use state::{BleScanEntry, BleSnapshot, ScanLinkHint, ScreenHostView};

/// Worker 线程回调：通过 `slint::invoke_from_event_loop` 在主线程刷新 UI。
pub type UiRefreshHook = Arc<dyn Fn() + Send + Sync>;
pub(crate) type UiRefreshSlot = Arc<Mutex<Option<UiRefreshHook>>>;

struct BleServiceInner {
    state: SharedBleState,
    cmd_tx: UnboundedSender<BleCommand>,
    event_rx: Mutex<mpsc::Receiver<()>>,
    ui_refresh: UiRefreshSlot,
    poll_policy: poll_policy::SharedPollPolicy,
    cancel_connect: Arc<AtomicBool>,
    /// 对外广播占用收音机时为 true。这段时间不能再开扫描。
    radio_hold: Arc<AtomicBool>,
}

#[derive(Clone)]
pub struct BleService {
    inner: Rc<BleServiceInner>,
}

impl BleService {
    pub fn new(
        modbus_live: SharedModbusLive,
        query_live: SharedQueryPollLive,
        query_generation: Arc<AtomicU64>,
        ota_live: SharedOtaLive,
    ) -> Self {
        let state: SharedBleState = Arc::new(Mutex::new(BleInner::default()));
        let poll_policy = poll_policy::PollPolicy::new_shared();
        let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::channel();
        let ui_refresh: UiRefreshSlot = Arc::new(Mutex::new(None));
        let cancel_connect = Arc::new(AtomicBool::new(false));
        let radio_hold = Arc::new(AtomicBool::new(false));

        let runtime = TokioRuntime::new();
        let worker_state = state.clone();
        let worker_ui_refresh = ui_refresh.clone();
        let worker_live = modbus_live.clone();
        let worker_query = query_live.clone();
        let worker_query_gen = query_generation.clone();
        let worker_policy = poll_policy.clone();
        let worker_cancel = cancel_connect.clone();
        runtime.spawn(async move {
            worker_main(
                cmd_rx,
                worker_state,
                event_tx,
                worker_ui_refresh,
                worker_live,
                worker_query,
                worker_query_gen,
                worker_policy,
                worker_cancel,
                ota_live,
            )
            .await;
        });

        Self {
            inner: Rc::new(BleServiceInner {
                state,
                cmd_tx,
                event_rx: Mutex::new(event_rx),
                ui_refresh,
                poll_policy,
                cancel_connect,
                radio_hold,
            }),
        }
    }

    /// 更新前台轮询目标（由 UI 在页面/标签切换时调用）。
    pub fn set_poll_foreground(&self, foreground: poll_policy::PollForeground) {
        let mut policy = self.inner.poll_policy.lock().expect("poll policy lock");
        if policy.ota_busy {
            policy.foreground = poll_policy::PollForeground::None;
            return;
        }
        if policy.foreground != foreground {
            log::info!(
                target: "ble_gui::poll",
                "轮询策略: {} → {}",
                poll_policy::describe_poll_foreground(&policy.foreground),
                poll_policy::describe_poll_foreground(&foreground),
            );
            policy.foreground = foreground;
            policy.wake.notify_one();
        }
    }

    /// 记录 UI 当前页面（worker 连接就绪时用于默认轮询目标）。
    pub fn set_ui_page(&self, page: AppPage) {
        self.inner
            .poll_policy
            .lock()
            .expect("poll policy lock")
            .ui_page = page;
    }

    pub fn ui_page(&self) -> AppPage {
        self.inner
            .poll_policy
            .lock()
            .expect("poll policy lock")
            .ui_page
    }

    pub fn modbus_disabled(&self) -> bool {
        self.inner
            .poll_policy
            .lock()
            .expect("poll policy lock")
            .modbus_disabled
    }

    pub fn shared_poll_policy(&self) -> poll_policy::SharedPollPolicy {
        self.inner.poll_policy.clone()
    }

    /// 注册 UI 刷新钩子（须在 `MainWindow` 创建后调用）。
    pub fn set_ui_refresh_hook(&self, hook: UiRefreshHook) {
        *self.inner.ui_refresh.lock().expect("ui refresh lock") = Some(hook);
    }

    pub fn snapshot(&self) -> BleSnapshot {
        self.inner.state.lock().expect("ble state lock").snapshot()
    }

    pub fn shared_state(&self) -> SharedBleState {
        self.inner.state.clone()
    }

    /// 拉取 worker 事件；若返回 true 表示 UI 应刷新。
    pub fn drain_events(&self) -> bool {
        let rx = self.inner.event_rx.lock().expect("event rx lock");
        let mut changed = false;
        while rx.try_recv().is_ok() {
            changed = true;
        }
        changed
    }

    pub fn radio_hold_flag(&self) -> Arc<AtomicBool> {
        self.inner.radio_hold.clone()
    }

    pub fn start_scan(&self) {
        if self.inner.radio_hold.load(Ordering::Acquire) {
            if let Ok(mut inner) = self.inner.state.lock() {
                inner.phase = LinkPhase::Idle;
                inner.status_detail = "正在对外广播，扫描已暂停".into();
            }
            return;
        }
        if self.is_scanning() {
            return;
        }
        let _ = self.inner.cmd_tx.send(BleCommand::StartScan);
    }

    pub fn stop_scan(&self) {
        let _ = self.inner.cmd_tx.send(BleCommand::StopScan { done: None });
    }

    /// 请求停扫描，并返回完成通知。Windows 上要等监听停掉才能开始广播。
    pub fn begin_stop_scan(&self) -> tokio::sync::oneshot::Receiver<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = self
            .inner
            .cmd_tx
            .send(BleCommand::StopScan { done: Some(tx) });
        rx
    }

    pub fn connect(&self, address: &str) -> bool {
        self.inner.cancel_connect.store(false, Ordering::Release);
        self.inner
            .cmd_tx
            .send(BleCommand::Connect {
                address: address.to_string(),
            })
            .is_ok()
    }

    /// 取消进行中的连接/定向查找（不走命令队列，立即生效）。
    pub fn cancel_connect(&self) {
        self.inner.cancel_connect.store(true, Ordering::Release);
        if let Ok(mut inner) = self.inner.state.lock() {
            if inner.phase == LinkPhase::Connecting {
                inner.phase = LinkPhase::Idle;
                inner.status_detail = "已取消连接".into();
            }
        }
        if let Ok(guard) = self.inner.ui_refresh.lock() {
            if let Some(hook) = guard.as_ref() {
                hook();
            }
        }
    }

    pub fn disconnect(&self) {
        let _ = self.inner.cmd_tx.send(BleCommand::Disconnect);
    }

    pub fn write_register(&self, address: u16, value: u16) {
        let _ = self
            .inner
            .cmd_tx
            .send(BleCommand::WriteRegister { address, value });
    }

    pub fn write_holding(
        &self,
        slave_id: u8,
        address: u16,
        values: Vec<u16>,
        bit: Option<u8>,
        field: Option<crate::services::ble::modbus::RegisterFieldPatch>,
    ) {
        let _ = self.inner.cmd_tx.send(BleCommand::WriteHolding {
            slave_id,
            address,
            values,
            bit,
            field,
        });
    }

    /// 读写 DispHost 上的屏幕服务（地址、0x80/0x81 明文、广播开关、快速配对）。
    pub fn display_host(
        &self,
        op: DisplayHostOp,
        done: tokio::sync::oneshot::Sender<Result<DisplayHostReply, String>>,
    ) {
        let _ = self.inner.cmd_tx.send(BleCommand::DisplayHost { op, done });
    }

    /// 磁吸屏连接配对：先写 21000 目标参数，再写配对模式寄存器。
    pub fn display_bind(
        &self,
        slave_id: u8,
        target_address: u16,
        target_regs: Vec<u16>,
        mode_address: u16,
        mode_value: u16,
        done: tokio::sync::oneshot::Sender<Result<(), String>>,
    ) {
        let _ = self.inner.cmd_tx.send(BleCommand::DisplayBind {
            slave_id,
            target_address,
            target_regs,
            mode_address,
            mode_value,
            done,
        });
    }

    pub fn start_ota(&self, job: OtaJob) {
        if let Ok(mut p) = self.inner.poll_policy.lock() {
            p.ota_busy = true;
            p.foreground = poll_policy::PollForeground::None;
            p.wake.notify_one();
        }
        let _ = self.inner.cmd_tx.send(BleCommand::StartOta { job });
    }

    pub fn start_http_ota(&self, job: HttpOtaJob) {
        if let Ok(mut p) = self.inner.poll_policy.lock() {
            p.ota_busy = true;
            p.foreground = poll_policy::PollForeground::None;
            p.wake.notify_one();
        }
        let _ = self.inner.cmd_tx.send(BleCommand::StartHttpOta { job });
    }

    pub fn is_connected(&self) -> bool {
        matches!(
            self.inner.state.lock().expect("ble state lock").phase,
            LinkPhase::GattReady | LinkPhase::Handshake | LinkPhase::Encrypted
        )
    }

    pub fn is_scanning(&self) -> bool {
        self.inner.state.lock().expect("ble state lock").phase == LinkPhase::Scanning
    }

    pub fn screen_hosts(&self) -> Vec<ScreenHostView> {
        self.inner
            .state
            .lock()
            .expect("ble state lock")
            .screen_host_views()
    }

    /// 60 秒没有新的磁吸屏广播就移出列表。扫描任务停了也要做，否则只会停在红色。
    pub fn drop_stale_screen_hosts(&self) -> bool {
        self.inner
            .state
            .lock()
            .expect("ble state lock")
            .prune_stale_screen_hosts(state::SCREEN_HOST_STALE_AFTER)
    }

    pub fn is_connecting(&self) -> bool {
        self.inner.state.lock().expect("ble state lock").phase == LinkPhase::Connecting
    }
}
