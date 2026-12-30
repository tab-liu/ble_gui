//! Display 页：连上 DispHost 后读它的地址，下发 0x80 / 0x81，并让它发快速配对。
//!
//! 屏幕数据以页面上的字段为准。字段一变就把完整的 16 字节写给 DispHost，
//! DispHost 替换缓存；广播开着时下一帧就是新内容。

mod frame;
pub(crate) mod screen;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;

use crate::services::ble::runtime::TokioRuntime;
use crate::services::ble::{BleService, DisplayHostOp, DisplayHostReply};

pub use frame::format_mac;
use screen::{Realtime, Settings, unix_timestamp};

pub use frame::{OpenedScreen, open_screen_mfg, parse_payload_hex};

/// 模拟主机的广播名。连上后打开 Display 页。
pub fn is_display_device(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    name == "disphost" || name.starts_with("disphost")
}

const CTRL_START: u8 = 0x01;
const CTRL_STOP: u8 = 0x02;
const RECORD_REALTIME: u8 = 0x80;
const RECORD_SETTINGS: u8 = 0x81;
const FAST_CMD_BIND: u8 = 1;
const FAST_CMD_UNBIND: u8 = 2;

pub type DisplayRefreshHook = Arc<dyn Fn(DisplaySnapshot) + Send + Sync>;

struct Shared {
    mac_text: Mutex<String>,
    adv_on: AtomicBool,
    status: Mutex<String>,
    realtime: Mutex<Realtime>,
    settings: Mutex<Settings>,
    hook: Mutex<Option<DisplayRefreshHook>>,
}

#[derive(Clone)]
pub struct DisplaySnapshot {
    pub local_mac: String,
    pub status: String,
    pub advertising: bool,
}

#[derive(Clone)]
pub struct DisplayService {
    shared: Arc<Shared>,
    runtime: Arc<TokioRuntime>,
}

impl DisplayService {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(Shared {
                mac_text: Mutex::new(String::new()),
                adv_on: AtomicBool::new(true),
                status: Mutex::new(String::new()),
                realtime: Mutex::new(Realtime::default()),
                settings: Mutex::new(Settings::default()),
                hook: Mutex::new(None),
            }),
            runtime: Arc::new(TokioRuntime::new()),
        }
    }

    pub fn set_refresh_hook(&self, hook: DisplayRefreshHook) {
        *self.shared.hook.lock().expect("display hook") = Some(hook);
        push(&self.shared);
    }

    pub fn snapshot(&self) -> DisplaySnapshot {
        DisplaySnapshot {
            local_mac: self.shared.mac_text.lock().expect("display mac").clone(),
            status: self.shared.status.lock().expect("display status").clone(),
            advertising: self.shared.adv_on.load(Ordering::Acquire),
        }
    }

    pub fn set_advertising(&self, on: bool) {
        self.shared.adv_on.store(on, Ordering::Release);
        push(&self.shared);
    }

    pub fn set_realtime(
        &self,
        soc: i32,
        minutes: i32,
        energy: i32,
        input: i32,
        output: i32,
        status: i32,
    ) {
        *self.shared.realtime.lock().expect("realtime") =
            Realtime::from_ui(soc, minutes, energy, input, output, status);
    }

    pub fn set_clock(
        &self,
        year: i32,
        month: i32,
        day: i32,
        hour: i32,
        minute: i32,
        second: i32,
    ) -> Result<(), String> {
        let timestamp = unix_timestamp(year, month, day, hour, minute, second)?;
        self.shared.settings.lock().expect("settings").timestamp = timestamp;
        Ok(())
    }

    /// 时间戳直接写成给定值。0 表示屏幕不显示时间。
    pub fn force_timestamp(&self, timestamp: u32) {
        self.shared.settings.lock().expect("settings").timestamp = timestamp;
    }

    pub fn set_settings(
        &self,
        year: i32,
        month: i32,
        day: i32,
        hour: i32,
        minute: i32,
        second: i32,
        work_mode: i32,
        money: i32,
        outage: i32,
        display_config: i32,
        work_config: i32,
        icons: i32,
    ) -> Result<(), String> {
        let timestamp = unix_timestamp(year, month, day, hour, minute, second)?;
        let mut settings = self.shared.settings.lock().expect("settings");
        settings.timestamp = timestamp;
        settings.work_mode = work_mode.clamp(0, 255) as u8;
        settings.money = money.clamp(0, i32::MAX) as u32;
        settings.outage_count = outage.clamp(0, 255) as u8;
        settings.display_config = display_config.clamp(0, 255) as u8;
        settings.work_config = work_config.clamp(0, i32::from(u16::MAX)) as u16;
        settings.icons = icons.clamp(0, 255) as u8;
        Ok(())
    }

    pub fn on_host_connected(&self, ble: &BleService) {
        self.read_mac(ble);
        self.flush_realtime(ble);
        self.flush_settings(ble);
        self.flush_adv(ble);
    }

    pub fn flush_realtime(&self, ble: &BleService) {
        let plain = self.shared.realtime.lock().expect("realtime").pack();
        self.write_record(ble, RECORD_REALTIME, plain);
    }

    pub fn flush_settings(&self, ble: &BleService) {
        let plain = self.shared.settings.lock().expect("settings").pack();
        self.write_record(ble, RECORD_SETTINGS, plain);
    }

    pub fn flush_adv(&self, ble: &BleService) {
        let on = self.shared.adv_on.load(Ordering::Acquire);
        let op = if on { CTRL_START } else { CTRL_STOP };
        self.write_control(ble, op);
    }

    pub fn quick_pair(&self, ble: &BleService) {
        self.shared.adv_on.store(true, Ordering::Release);
        push(&self.shared);
        self.write_fast(ble, FAST_CMD_BIND);
    }

    pub fn quick_unbind(&self, ble: &BleService) {
        self.shared.adv_on.store(true, Ordering::Release);
        push(&self.shared);
        self.write_fast(ble, FAST_CMD_UNBIND);
    }

    fn read_mac(&self, ble: &BleService) {
        let (tx, rx) = oneshot::channel();
        ble.display_host(DisplayHostOp::ReadMac, tx);
        let shared = self.shared.clone();
        self.runtime.spawn(async move {
            let text = match rx.await.unwrap_or_else(|_| Err("读取地址被中断".into())) {
                Ok(DisplayHostReply::Mac(mac)) => format_mac(&mac),
                Ok(DisplayHostReply::Ack) => "读取地址没有返回数据".into(),
                Err(err) => {
                    set_status(&shared, err);
                    return;
                }
            };
            *shared.mac_text.lock().expect("display mac") = text;
            push(&shared);
        });
    }

    fn write_record(&self, ble: &BleService, kind: u8, plain: [u8; 16]) {
        let (tx, rx) = oneshot::channel();
        ble.display_host(DisplayHostOp::WriteRecord { kind, plain }, tx);
        let shared = self.shared.clone();
        self.runtime.spawn(async move {
            if let Ok(Err(err)) = rx.await {
                set_status(&shared, format!("下发 {:02X} 失败：{err}", kind));
            }
        });
    }

    fn write_control(&self, ble: &BleService, op: u8) {
        self.write_host(ble, DisplayHostOp::Control(op));
    }

    fn write_fast(&self, ble: &BleService, cmd: u8) {
        self.write_host(ble, DisplayHostOp::FastMatch(cmd));
    }

    fn write_host(&self, ble: &BleService, op: DisplayHostOp) {
        let (tx, rx) = oneshot::channel();
        ble.display_host(op, tx);
        let shared = self.shared.clone();
        self.runtime.spawn(async move {
            if let Ok(Err(err)) = rx.await {
                set_status(&shared, err);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::is_display_device;

    #[test]
    fn display_name_matches_disphost() {
        assert!(is_display_device("DispHost"));
        assert!(is_display_device("  disphost"));
        assert!(!is_display_device("Display 11234567890"));
        assert!(!is_display_device("AP500123"));
    }
}

fn set_status(shared: &Shared, text: impl Into<String>) {
    *shared.status.lock().expect("display status") = text.into();
    push(shared);
}

fn push(shared: &Shared) {
    let snap = DisplaySnapshot {
        local_mac: shared.mac_text.lock().expect("display mac").clone(),
        status: shared.status.lock().expect("display status").clone(),
        advertising: shared.adv_on.load(Ordering::Acquire),
    };
    let hook = shared.hook.lock().expect("display hook").clone();
    if let Some(hook) = hook {
        hook(snap);
    }
}
