//! 蓝牙 UI 状态（主线程读取，worker 写入）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 扫描时从厂商广播推断的占用提示。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScanLinkHint {
    #[default]
    Unknown,
    Available,
    Occupied,
}

#[derive(Clone, Debug)]
pub struct BleScanEntry {
    pub name: String,
    pub address: String,
    /// 当前信号强度，随广播实时更新。
    pub rssi: i32,
    /// 广播中包含 FF00 服务，判定为目标 BLUETTI 设备。
    pub is_target: bool,
    pub link_hint: ScanLinkHint,
}

impl BleScanEntry {
    pub fn rssi_text(&self) -> String {
        format!("{} dBm", self.rssi)
    }
}

/// 屏幕主机超过这个时间没有新的 `0x80` / `0x81` / `0x85`，就从 Display 列表移除。
pub const SCREEN_HOST_STALE_AFTER: Duration = Duration::from_secs(60);

/// 一台正在给磁吸屏广播的主机。明文是解开后的 16 字节，没有收到的那一帧是 `None`。
#[derive(Clone, Debug)]
pub struct ScreenHost {
    pub address: String,
    pub name: String,
    pub rssi: i32,
    pub host_connected: bool,
    pub realtime: Option<[u8; 16]>,
    pub settings: Option<[u8; 16]>,
    pub bind: Option<[u8; 16]>,
    pub realtime_seq: u32,
    pub settings_seq: u32,
    pub bind_seq: u32,
    /// 原文和上一帧不同时加一。界面上的蓝点看这个。
    pub realtime_fresh_seq: u32,
    pub settings_fresh_seq: u32,
    pub bind_fresh_seq: u32,
    seen: Instant,
    rssi_pushed: Instant,
    /// 上一帧磁吸屏厂商数据。内容没变就不当作新的屏幕广播。
    last_frame: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct ScreenHostView {
    pub address: String,
    pub name: String,
    pub rssi: i32,
    pub host_connected: bool,
    pub realtime: Option<[u8; 16]>,
    pub settings: Option<[u8; 16]>,
    pub bind: Option<[u8; 16]>,
    pub silent: Duration,
    pub realtime_seq: u32,
    pub settings_seq: u32,
    pub bind_seq: u32,
    pub realtime_fresh_seq: u32,
    pub settings_fresh_seq: u32,
    pub bind_fresh_seq: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkPhase {
    Idle,
    Scanning,
    Connecting,
    GattReady,
    Handshake,
    Encrypted,
}

#[derive(Clone, Debug)]
pub struct BleSnapshot {
    pub connected: bool,
    pub scanning: bool,
    pub connecting: bool,
    pub status_text: String,
    pub device_name: String,
    pub device_address: String,
    pub rssi_text: String,
    pub action_text: String,
    pub scan_devices: Vec<BleScanEntry>,
    pub scan_list_generation: u64,
    pub encryption_ready: bool,
}

pub struct BleInner {
    pub phase: LinkPhase,
    pub device_name: String,
    pub device_address: String,
    pub rssi: i32,
    pub scan_devices: Vec<BleScanEntry>,
    /// 听到 `0x80` / `0x81` 的主机，按广播地址区分。
    screen_hosts: Vec<ScreenHost>,
    /// 每个地址最后一帧磁吸屏原文。主机被超时删掉后仍留着，避免适配器缓存把同一帧又插回来。
    screen_last_frames: HashMap<String, Vec<u8>>,
    /// 同一地址其它广播（可连接包、扫描响应）里见过的主机名。
    adv_names: HashMap<String, String>,
    /// 本次扫描里最近一次真正收到广播的时刻。适配器缓存里的旧设备没有这项。
    scan_seen_at: HashMap<String, Instant>,
    pub scan_list_generation: u64,
    pub status_detail: String,
    pub encryption_ready: bool,
}

impl Default for BleInner {
    fn default() -> Self {
        Self {
            phase: LinkPhase::Idle,
            device_name: String::new(),
            device_address: String::new(),
            rssi: 0,
            scan_devices: Vec::new(),
            screen_hosts: Vec::new(),
            screen_last_frames: HashMap::new(),
            adv_names: HashMap::new(),
            scan_seen_at: HashMap::new(),
            scan_list_generation: 0,
            status_detail: String::new(),
            encryption_ready: false,
        }
    }
}

impl BleInner {
    pub fn clear_scan_results(&mut self) {
        self.scan_devices.clear();
        self.scan_seen_at.clear();
        self.screen_hosts.clear();
    }

    /// 记下可连接广播或扫描响应里的主机名。屏幕数据那条广播本身不带名字。
    pub fn remember_adv_name(&mut self, address: &str, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty()
            || is_placeholder_scan_name(name)
            || crate::services::ble_favorites::addresses_equal(name, address)
        {
            return false;
        }
        let key = crate::services::ble_favorites::normalize_address(address);
        if self.adv_names.get(&key).map(String::as_str) != Some(name) {
            self.adv_names.insert(key, name.to_string());
        }
        let Some(host) = self
            .screen_hosts
            .iter_mut()
            .find(|host| crate::services::ble_favorites::addresses_equal(&host.address, address))
        else {
            return false;
        };
        if host.name == name {
            return false;
        }
        host.name = name.to_string();
        true
    }

    fn cached_adv_name(&self, address: &str) -> String {
        let key = crate::services::ble_favorites::normalize_address(address);
        if let Some(name) = self.adv_names.get(&key) {
            return name.clone();
        }
        self.scan_devices
            .iter()
            .find(|device| {
                crate::services::ble_favorites::addresses_equal(&device.address, address)
                    && !is_placeholder_scan_name(&device.name)
                    && !crate::services::ble_favorites::addresses_equal(&device.name, address)
            })
            .map(|device| device.name.clone())
            .unwrap_or_default()
    }

    /// 记下这台主机的一帧屏幕数据。`frame` 是厂商数据原文。
    /// 解开成功就给对应记录加一，绿点按这个次数闪。
    /// 原文和上一帧不同时再给 fresh 序号加一，蓝点按这个次数闪。
    /// 和上次原文相同不刷新这台主机自己的超时。
    pub fn note_screen_adv(
        &mut self,
        address: &str,
        name: &str,
        rssi: i32,
        host_connected: bool,
        record: u8,
        plain: [u8; 16],
        frame: &[u8],
    ) -> bool {
        let provided = name.trim();
        let fallback = if provided.is_empty() {
            self.cached_adv_name(address)
        } else {
            String::new()
        };
        let resolved = if provided.is_empty() {
            fallback.as_str()
        } else {
            provided
        };
        if !resolved.is_empty()
            && !is_placeholder_scan_name(resolved)
            && !crate::services::ble_favorites::addresses_equal(resolved, address)
        {
            let key = crate::services::ble_favorites::normalize_address(address);
            if self.adv_names.get(&key).map(String::as_str) != Some(resolved) {
                self.adv_names.insert(key, resolved.to_string());
            }
        }
        let resolved = resolved.to_string();
        let frame_key = crate::services::ble_favorites::normalize_address(address);
        let idx = self.screen_hosts.iter().position(|host| {
            crate::services::ble_favorites::addresses_equal(&host.address, address)
        });
        // 列表里已经没有这台主机时，适配器 properties 里往往还是关掉广播前的最后一包。
        // 原文相同就不要新建，否则删掉后会马上冒出一条只带着最后那个记录（常见是 0x80）的主机。
        if idx.is_none()
            && self.screen_last_frames.get(&frame_key).map(Vec::as_slice) == Some(frame)
        {
            return false;
        }
        let host = if let Some(idx) = idx {
            &mut self.screen_hosts[idx]
        } else {
            self.screen_hosts.push(ScreenHost {
                address: address.to_string(),
                name: resolved.clone(),
                rssi,
                host_connected,
                realtime: None,
                settings: None,
                bind: None,
                realtime_seq: 0,
                settings_seq: 0,
                bind_seq: 0,
                realtime_fresh_seq: 0,
                settings_fresh_seq: 0,
                bind_fresh_seq: 0,
                seen: Instant::now(),
                rssi_pushed: Instant::now(),
                last_frame: Vec::new(),
            });
            self.screen_hosts.last_mut().expect("just pushed")
        };
        let fresh = host.last_frame.as_slice() != frame;
        if fresh && host.rssi != rssi {
            let due = host.rssi_pushed.elapsed() >= Duration::from_millis(800);
            host.rssi = rssi;
            if due {
                host.rssi_pushed = Instant::now();
            }
        }
        host.host_connected = host_connected;
        if fresh {
            host.last_frame = frame.to_vec();
            host.seen = Instant::now();
            self.screen_last_frames.insert(frame_key, frame.to_vec());
            match record {
                0x81 => host.settings_fresh_seq = host.settings_fresh_seq.wrapping_add(1),
                0x85 => host.bind_fresh_seq = host.bind_fresh_seq.wrapping_add(1),
                _ => host.realtime_fresh_seq = host.realtime_fresh_seq.wrapping_add(1),
            }
        }
        match record {
            0x81 => host.settings_seq = host.settings_seq.wrapping_add(1),
            0x85 => host.bind_seq = host.bind_seq.wrapping_add(1),
            _ => host.realtime_seq = host.realtime_seq.wrapping_add(1),
        }
        if !resolved.is_empty() && host.name != resolved {
            host.name = resolved;
        }
        let slot = match record {
            0x81 => &mut host.settings,
            0x85 => &mut host.bind,
            _ => &mut host.realtime,
        };
        if slot.as_ref() != Some(&plain) {
            *slot = Some(plain);
        }
        true
    }

    pub fn prune_stale_screen_hosts(&mut self, max_age: Duration) -> bool {
        let before = self.screen_hosts.len();
        self.screen_hosts
            .retain(|host| host.seen.elapsed() <= max_age);
        self.screen_hosts.len() != before
    }

    pub fn screen_host_views(&self) -> Vec<ScreenHostView> {
        self.screen_hosts
            .iter()
            .map(|host| ScreenHostView {
                address: host.address.clone(),
                name: host.name.clone(),
                rssi: host.rssi,
                host_connected: host.host_connected,
                realtime: host.realtime,
                settings: host.settings,
                bind: host.bind,
                silent: host.seen.elapsed(),
                realtime_seq: host.realtime_seq,
                settings_seq: host.settings_seq,
                bind_seq: host.bind_seq,
                realtime_fresh_seq: host.realtime_fresh_seq,
                settings_fresh_seq: host.settings_fresh_seq,
                bind_fresh_seq: host.bind_fresh_seq,
            })
            .collect()
    }

    /// `live` 为真才表示这次扫描刚收到广播。缓存里的旧外设传 `false`：
    /// 不新增、不刷新“仍在附近”的时间，只补已在列表中的设备名。
    pub fn upsert_advertisement(
        &mut self,
        name: &str,
        address: &str,
        rssi: i32,
        is_target: bool,
        link_hint: ScanLinkHint,
        live: bool,
    ) {
        if !is_target {
            return;
        }
        let name = name.trim();
        let existing_idx = self
            .scan_devices
            .iter()
            .position(|d| crate::services::ble_favorites::addresses_equal(&d.address, address));
        if let Some(idx) = existing_idx {
            let mut changed = false;
            if live {
                changed = self.scan_devices[idx].rssi != rssi
                    || self.scan_devices[idx].link_hint != link_hint;
                self.scan_devices[idx].rssi = rssi;
                self.scan_devices[idx].link_hint = link_hint;
                self.scan_devices[idx].is_target = true;
                let key = self.scan_devices[idx].address.clone();
                self.scan_seen_at.insert(key, Instant::now());
            }
            if !name.is_empty() && self.scan_devices[idx].name != name {
                self.scan_devices[idx].name = name.to_string();
                changed = true;
            }
            if changed {
                self.scan_list_generation += 1;
            }
        } else if live {
            let display_name = if !name.is_empty() {
                name.to_string()
            } else {
                placeholder_name(address)
            };
            let stored = address.to_string();
            self.scan_seen_at.insert(stored.clone(), Instant::now());
            self.scan_devices.push(BleScanEntry {
                name: display_name,
                address: stored,
                rssi,
                is_target,
                link_hint,
            });
            self.scan_list_generation += 1;
        }
    }

    /// 去掉本次扫描里一段时间没有新广播的设备。
    pub fn prune_stale_scan_devices(&mut self, max_age: Duration) -> bool {
        let now = Instant::now();
        let stale: Vec<String> = self
            .scan_devices
            .iter()
            .filter(|d| {
                self.scan_seen_at
                    .get(&d.address)
                    .map(|seen| now.duration_since(*seen) > max_age)
                    .unwrap_or(true)
            })
            .map(|d| d.address.clone())
            .collect();
        if stale.is_empty() {
            return false;
        }
        self.scan_devices
            .retain(|d| !stale.iter().any(|address| address == &d.address));
        for address in &stale {
            self.scan_seen_at.remove(address);
        }
        self.scan_list_generation += 1;
        true
    }

    pub fn snapshot(&self) -> BleSnapshot {
        let scanning = self.phase == LinkPhase::Scanning;
        let connecting = self.phase == LinkPhase::Connecting;
        let connected = matches!(
            self.phase,
            LinkPhase::GattReady | LinkPhase::Handshake | LinkPhase::Encrypted
        );

        let status_text = match self.phase {
            LinkPhase::Idle if connected => "已连接".into(),
            LinkPhase::Idle if !self.status_detail.is_empty() => self.status_detail.clone(),
            LinkPhase::Idle => "未连接".into(),
            LinkPhase::Scanning => "扫描中".into(),
            LinkPhase::Connecting => {
                if self.status_detail.is_empty() {
                    "连接中".into()
                } else {
                    self.status_detail.clone()
                }
            }
            LinkPhase::GattReady => "已连接".into(),
            LinkPhase::Handshake => "鉴权中".into(),
            LinkPhase::Encrypted => "已连接（加密）".into(),
        };

        BleSnapshot {
            connected,
            scanning,
            connecting,
            status_text,
            device_name: self.device_name.clone(),
            device_address: self.device_address.clone(),
            rssi_text: if connected {
                format_connected_rssi(self.rssi)
            } else {
                String::new()
            },
            action_text: if connected {
                "断开".into()
            } else if connecting {
                "取消".into()
            } else if scanning {
                "结束扫描".into()
            } else {
                "扫描设备".into()
            },
            scan_devices: self.scan_devices.clone(),
            scan_list_generation: self.scan_list_generation,
            encryption_ready: self.encryption_ready,
        }
    }
}

pub type SharedBleState = Arc<Mutex<BleInner>>;

fn placeholder_name(address: &str) -> String {
    format!("蓝牙设备 ({address})")
}

/// 连接后 GATT 往往不再更新广播 RSSI；0 / ≤-100 视为未知，避免画出假的 -100 dBm。
fn format_connected_rssi(rssi: i32) -> String {
    if rssi == 0 || rssi <= -100 {
        "—".into()
    } else {
        format!("{rssi} dBm")
    }
}

/// 尚未解析到广播名称时的占位显示名。
pub fn is_placeholder_scan_name(name: &str) -> bool {
    name.starts_with("蓝牙设备 (") && name.ends_with(')')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upsert_merges_same_mac_with_different_separators() {
        let mut inner = BleInner::default();
        inner.upsert_advertisement(
            "A",
            "aa-bb-cc-dd-ee-ff",
            -60,
            true,
            ScanLinkHint::Available,
            true,
        );
        inner.upsert_advertisement(
            "B",
            "AA:BB:CC:DD:EE:FF",
            -55,
            true,
            ScanLinkHint::Available,
            true,
        );
        assert_eq!(inner.scan_devices.len(), 1);
        assert_eq!(inner.scan_devices[0].name, "B");
        assert_eq!(inner.scan_devices[0].rssi, -55);
    }

    #[test]
    fn screen_host_uses_name_from_the_other_advertisement() {
        let mut inner = BleInner::default();
        assert!(!inner.remember_adv_name("AA:BB:CC:DD:EE:FF", "DispHost"));
        inner.note_screen_adv(
            "aa:bb:cc:dd:ee:ff",
            "",
            -25,
            true,
            0x80,
            [0; 16],
            b"frame-1",
        );
        let hosts = inner.screen_host_views();
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].name, "DispHost");
        assert!(inner.remember_adv_name("AA-BB-CC-DD-EE-FF", "DispHost2"));
        assert_eq!(inner.screen_host_views()[0].name, "DispHost2");
    }

    #[test]
    fn repeated_screen_frame_does_not_refresh_that_host() {
        let mut inner = BleInner::default();
        inner.note_screen_adv(
            "aa:bb:cc:dd:ee:01",
            "A",
            -20,
            false,
            0x80,
            [1; 16],
            b"pkt-a",
        );
        inner.note_screen_adv(
            "aa:bb:cc:dd:ee:02",
            "B",
            -30,
            false,
            0x80,
            [2; 16],
            b"pkt-b",
        );
        let old = Instant::now() - Duration::from_secs(25);
        inner.screen_hosts[0].seen = old;
        let other = inner.screen_hosts[1].seen;
        inner.note_screen_adv(
            "aa:bb:cc:dd:ee:01",
            "A",
            -20,
            false,
            0x80,
            [1; 16],
            b"pkt-a",
        );
        assert_eq!(inner.screen_hosts[0].seen, old);
        assert_eq!(inner.screen_hosts[0].realtime_seq, 2);
        assert_eq!(inner.screen_hosts[0].realtime_fresh_seq, 1);
        assert_eq!(inner.screen_hosts[1].seen, other);
        assert_eq!(inner.screen_hosts[1].realtime_seq, 1);
        assert_eq!(inner.screen_hosts[1].realtime_fresh_seq, 1);
        inner.note_screen_adv(
            "aa:bb:cc:dd:ee:01",
            "A",
            -18,
            false,
            0x80,
            [3; 16],
            b"pkt-a2",
        );
        assert_eq!(inner.screen_hosts[0].realtime_seq, 3);
        assert_eq!(inner.screen_hosts[0].realtime_fresh_seq, 2);
        assert!(inner.screen_hosts[0].seen > old);
        assert_eq!(inner.screen_hosts[1].seen, other);
    }

    #[test]
    fn pruned_host_is_not_revived_by_the_cached_frame() {
        let mut inner = BleInner::default();
        inner.note_screen_adv(
            "aa:bb:cc:dd:ee:01",
            "A",
            -20,
            false,
            0x80,
            [1; 16],
            b"pkt-80",
        );
        inner.screen_hosts[0].seen = Instant::now() - Duration::from_secs(61);
        assert!(inner.prune_stale_screen_hosts(SCREEN_HOST_STALE_AFTER));
        assert!(inner.screen_hosts.is_empty());
        assert!(!inner.note_screen_adv(
            "AA:BB:CC:DD:EE:01",
            "A",
            -20,
            false,
            0x80,
            [1; 16],
            b"pkt-80",
        ));
        assert!(inner.screen_hosts.is_empty());
        assert!(inner.note_screen_adv(
            "aa:bb:cc:dd:ee:01",
            "A",
            -18,
            false,
            0x81,
            [2; 16],
            b"pkt-81",
        ));
        assert_eq!(inner.screen_hosts.len(), 1);
        assert!(inner.screen_hosts[0].realtime.is_none());
        assert_eq!(inner.screen_hosts[0].settings, Some([2; 16]));
    }

    #[test]
    fn cached_advertisement_does_not_add_or_refresh_presence() {
        let mut inner = BleInner::default();
        inner.upsert_advertisement("A", "aa:bb", -50, true, ScanLinkHint::Available, false);
        assert!(inner.scan_devices.is_empty());

        inner.upsert_advertisement("A", "aa:bb", -50, true, ScanLinkHint::Available, true);
        let seen = inner.scan_seen_at.get("aa:bb").copied().unwrap();
        let backdated = seen.checked_sub(Duration::from_secs(30)).unwrap_or(seen);
        inner.scan_seen_at.insert("aa:bb".into(), backdated);
        inner.upsert_advertisement("A2", "aa:bb", -20, true, ScanLinkHint::Available, false);
        assert_eq!(inner.scan_devices[0].rssi, -50);
        assert_eq!(inner.scan_devices[0].name, "A2");
        assert!(inner.prune_stale_scan_devices(Duration::from_secs(8)));
        assert!(inner.scan_devices.is_empty());
    }

    #[test]
    fn connected_rssi_hides_placeholder() {
        assert_eq!(format_connected_rssi(0), "—");
        assert_eq!(format_connected_rssi(-100), "—");
        assert_eq!(format_connected_rssi(-67), "-67 dBm");
    }
}
