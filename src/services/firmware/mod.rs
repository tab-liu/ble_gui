//! 设备固件升级：本地选文件、自动识别头、MD5。
//!
//! 传输由 BLE worker 走两条路径：OTA Start + XMODEM-1K，或本机 HTTP + BLE `00 09` JSON。
//!
//! 识别顺序：POWEROAK（ARM/DSP 等）→ ESP 镜像（IOT）→ LE5010（下发类型仍是 IOT）。
//! 都不是时保留文件，等用户手动选类型。
//!
//! 进度：类型 0（ESP IOT 与 LE5010）只有传输阶段（0–100）；其余固件传输占 0–50，IOT→CAN 占 50–100。
//! 当前阶段写在 `stage_text`。

use std::cell::RefCell;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use md5::{Digest, Md5};

pub mod header;
pub mod http_cmd;
pub mod lan;
pub mod ota_pack;

use header::{
    FIRMWARE_MAX_BYTES, FirmwareInfo, classify, part_number_wire, part_revision, same_part_family,
    wire_version_for_device,
};
use http_cmd::{HttpNetCheck, check_http_lan, format_not_same_lan};

pub use crate::ui::FirmwarePhase;

pub const IOT_DEFAULT_OTA_VERSION: u32 = 100600199;

/// Worker 与 UI 共享的传输进度。
#[derive(Clone, Debug)]
pub struct OtaLive {
    pub running: bool,
    pub cancel: bool,
    pub phase: FirmwarePhase,
    pub pc_percent: i32,
    pub device_percent: i32,
    /// IOT 自身升级只有蓝牙阶段，总进度不按 50/50 折算。
    pub ble_only: bool,
    pub stage_text: String,
    pub result_text: String,
    pub fail_reason: String,
    pub status_text: String,
    /// 点「开始升级」的时刻；未开始则为 `None`。
    pub started_at: Option<Instant>,
    /// 结束时冻结的耗时，避免成功/失败后继续走秒。
    pub elapsed_frozen: Option<Duration>,
    /// 停止升级时 ETX 未能让设备退出，由 worker 断开 GATT 以恢复 Wi-Fi。
    /// IOT 升级成功后也会置位，用来主动拆掉即将重启的连接。
    pub request_disconnect: bool,
    /// 主动断开完成后立刻重新扫描，不等设备自己掉线。
    pub rescan_after_disconnect: bool,
}

impl Default for OtaLive {
    fn default() -> Self {
        Self {
            running: false,
            cancel: false,
            phase: FirmwarePhase::Idle,
            pc_percent: 0,
            device_percent: 0,
            ble_only: false,
            stage_text: String::new(),
            result_text: String::new(),
            fail_reason: String::new(),
            status_text: String::new(),
            started_at: None,
            elapsed_frozen: None,
            request_disconnect: false,
            rescan_after_disconnect: false,
        }
    }
}

impl OtaLive {
    /// 升级结束时停表；重复调用保持第一次的耗时。
    pub fn freeze_elapsed(&mut self) {
        if self.elapsed_frozen.is_none() {
            if let Some(start) = self.started_at {
                self.elapsed_frozen = Some(start.elapsed());
            }
        }
    }
}

pub type SharedOtaLive = Arc<Mutex<OtaLive>>;

pub fn new_shared_ota() -> SharedOtaLive {
    Arc::new(Mutex::new(OtaLive::default()))
}

#[derive(Clone)]
pub struct OtaJob {
    pub firmware: Arc<[u8]>,
    pub firmware_type: u8,
    pub version: u32,
}

#[derive(Clone)]
pub struct HttpOtaJob {
    pub firmware: Arc<[u8]>,
    pub firmware_type: u8,
    pub version: u32,
    pub md5: String,
    pub model: String,
    pub sn: String,
    pub local_ip: Ipv4Addr,
    pub sta_ip: Ipv4Addr,
    /// 对应 JSON `force`：跳过「新版本必须比当前高」的下载前判断。
    pub force: bool,
}

#[derive(Clone, Debug)]
pub struct FirmwareSnapshot {
    pub device_version: String,
    pub device_type: String,
    pub device_sn: String,
    pub status_text: String,
    pub file_name: String,
    pub file_size_text: String,
    pub md5: String,
    pub type_text: String,
    pub image_version: String,
    pub layout_text: String,
    pub parse_source: String,
    pub dev_model: String,
    /// LE5010 尾包 CRC32 状态；其它类型为空。
    pub pack_crc_text: String,
    /// LE5010 验签尾状态；其它类型为空。
    pub pack_sign_text: String,
    pub pack_sign_ok: bool,
    pub ota_version_text: String,
    pub has_file: bool,
    pub phase: FirmwarePhase,
    pub progress: i32,
    pub stage_text: String,
    pub elapsed_text: String,
    pub result_text: String,
    pub fail_reason: String,
    pub can_start: bool,
    pub can_stop: bool,
    pub part_mismatch: bool,
    pub force: bool,
    /// 自动识别失败，界面显示类型下拉框。
    pub type_manual: bool,
    /// 下拉框下标。0 是「请选择类型」，其后与 [`header::TYPE_NAMES`] 对齐。
    pub type_index: i32,
}

struct SelectedFile {
    #[allow(dead_code)]
    path: PathBuf,
    name: String,
    size: u64,
    md5: String,
    info: FirmwareInfo,
    bytes: Arc<[u8]>,
}

struct FirmwareInner {
    device_version: String,
    device_type: String,
    device_sn: String,
    device_iot_version: Option<u32>,
    device_software: Vec<(u16, u32)>,
    selected: Option<SelectedFile>,
    parse_error: Option<String>,
    ota_version_text: String,
    /// 自动填入的料号可被后续设备信息覆盖；用户手改后不再覆盖。
    ota_version_auto: bool,
    /// 下载前版本判断：false=默认 0，版本不够新则不开传。
    force: bool,
    phase: FirmwarePhase,
    stage_text: String,
    result_text: String,
    fail_reason: String,
    status_text: String,
    /// 用于在「未连接 → 已连接」时清掉上次升级进度，保留已选固件。
    ble_connected: bool,
}

#[derive(Clone)]
pub struct FirmwareService {
    inner: Rc<RefCell<FirmwareInner>>,
    ota: SharedOtaLive,
}

impl FirmwareService {
    pub fn new(ota: SharedOtaLive) -> Self {
        Self {
            inner: Rc::new(RefCell::new(FirmwareInner {
                device_version: "—".into(),
                device_type: "—".into(),
                device_sn: "—".into(),
                device_iot_version: None,
                device_software: Vec::new(),
                selected: None,
                parse_error: None,
                ota_version_text: String::new(),
                ota_version_auto: true,
                force: false,
                phase: FirmwarePhase::Idle,
                stage_text: "等待选择固件".into(),
                result_text: "—".into(),
                fail_reason: String::new(),
                status_text: String::new(),
                ble_connected: false,
            })),
            ota,
        }
    }

    pub fn is_running(&self) -> bool {
        self.ota.lock().map(|g| g.running).unwrap_or(false)
    }

    fn reset_ota_outcome(&self) {
        if let Ok(mut g) = self.ota.lock() {
            if g.running {
                return;
            }
            *g = OtaLive::default();
        }
    }

    /// 每次 UI 刷新同步连接边沿：重新连上时清进度和结果，不丢已选固件。
    pub fn sync_connection(&self, connected: bool) {
        let rising = {
            let mut inner = self.inner.borrow_mut();
            let rising = connected && !inner.ble_connected;
            inner.ble_connected = connected;
            rising
        };
        if rising {
            self.clear_progress_keep_file();
        }
    }

    fn clear_progress_keep_file(&self) {
        if self.is_running() {
            return;
        }
        self.reset_ota_outcome();
        let mut inner = self.inner.borrow_mut();
        if inner.parse_error.is_some() {
            return;
        }
        if inner.selected.is_some() {
            inner.phase = FirmwarePhase::Ready;
            inner.stage_text = "已验证，等待升级".into();
            inner.result_text = "待升级".into();
            inner.fail_reason.clear();
            inner.status_text.clear();
        } else {
            inner.phase = FirmwarePhase::Idle;
            inner.stage_text = "等待选择固件".into();
            inner.result_text = "—".into();
            inner.fail_reason.clear();
            inner.status_text.clear();
        }
    }

    pub fn snapshot(&self, device_connected: bool) -> FirmwareSnapshot {
        let inner = self.inner.borrow();
        let ota = self.ota.lock().ok();
        let version_ok = parse_ota_version_text(&inner.ota_version_text).is_ok();
        let parse_ok = inner.selected.is_some();
        let type_ready = inner
            .selected
            .as_ref()
            .is_some_and(|sel| sel.info.type_ready);
        let running = ota.as_ref().is_some_and(|g| g.running);
        let ota_phase = ota.as_ref().map(|g| g.phase).unwrap_or(FirmwarePhase::Idle);
        let phase = if running {
            FirmwarePhase::Running
        } else if ota_phase == FirmwarePhase::Success || ota_phase == FirmwarePhase::Failed {
            ota_phase
        } else {
            inner.phase
        };
        let pc = ota.as_ref().map(|g| g.pc_percent).unwrap_or(0);
        let device = ota.as_ref().map(|g| g.device_percent).unwrap_or(0);
        let ble_only = ota.as_ref().map(|g| g.ble_only).unwrap_or(false);
        let (
            file_name,
            file_size_text,
            md5,
            type_text,
            image_version,
            layout_text,
            parse_source,
            dev_model,
        ) = if let Some(sel) = &inner.selected {
            (
                sel.name.clone(),
                format_size(sel.size),
                sel.md5.clone(),
                if sel.info.layout == header::HeaderLayout::Le5010 {
                    "LE5010".into()
                } else if !sel.info.type_ready {
                    "未选择".into()
                } else {
                    format!("{}  ·  {}", sel.info.type_name(), sel.info.type_code)
                },
                sel.info.version_text(),
                sel.info.layout.label().to_string(),
                if sel.info.parse_source.is_empty() {
                    "—".into()
                } else {
                    sel.info.parse_source.clone()
                },
                if sel.info.dev_model.is_empty() {
                    "—".into()
                } else {
                    sel.info.dev_model.clone()
                },
            )
        } else {
            (
                "未选择".into(),
                "—".into(),
                "—".into(),
                "—".into(),
                "—".into(),
                "—".into(),
                "—".into(),
                "—".into(),
            )
        };

        let (pack_crc_text, pack_sign_text, pack_sign_ok) = inner
            .selected
            .as_ref()
            .filter(|sel| sel.info.layout == header::HeaderLayout::Le5010)
            .map(|sel| {
                (
                    ota_pack::le5010_crc_hint(&sel.bytes).to_string(),
                    ota_pack::le5010_sign_hint(&sel.bytes).to_string(),
                    ota_pack::has_le5010_signature(&sel.bytes),
                )
            })
            .unwrap_or_else(|| (String::new(), String::new(), true));

        let mismatch = inner.selected.as_ref().and_then(|sel| {
            part_mismatch_message(sel.info.type_code, sel.info.version, &inner.device_software)
        });
        let stale = inner.selected.as_ref().and_then(|sel| {
            version_not_newer_message(
                sel.info.type_code,
                upgrade_compare_version(sel.info.version, &inner.ota_version_text),
                &inner.device_software,
                inner.device_iot_version,
                inner.force,
            )
        });
        let status_text = if let Some(err) = &inner.parse_error {
            err.clone()
        } else if running
            || ota_phase == FirmwarePhase::Success
            || ota_phase == FirmwarePhase::Failed
        {
            ota.as_ref()
                .map(|g| g.status_text.clone())
                .unwrap_or_default()
        } else if let Some(msg) = &mismatch {
            msg.clone()
        } else if let Some(msg) = &stale {
            msg.clone()
        } else {
            inner.status_text.clone()
        };

        let stage_text =
            if running || ota_phase == FirmwarePhase::Success || ota_phase == FirmwarePhase::Failed
            {
                ota.as_ref()
                    .map(|g| g.stage_text.clone())
                    .unwrap_or_else(|| inner.stage_text.clone())
            } else {
                inner.stage_text.clone()
            };

        let elapsed_text = ota.as_ref().map(|g| elapsed_display(g)).unwrap_or_default();

        let (result_text, fail_reason) =
            if ota_phase == FirmwarePhase::Success || ota_phase == FirmwarePhase::Failed {
                (
                    ota.as_ref()
                        .map(|g| g.result_text.clone())
                        .unwrap_or_else(|| inner.result_text.clone()),
                    ota.as_ref()
                        .map(|g| g.fail_reason.clone())
                        .unwrap_or_else(|| inner.fail_reason.clone()),
                )
            } else {
                (inner.result_text.clone(), inner.fail_reason.clone())
            };

        FirmwareSnapshot {
            device_version: inner.device_version.clone(),
            device_type: inner.device_type.clone(),
            device_sn: inner.device_sn.clone(),
            status_text,
            file_name,
            file_size_text,
            md5,
            type_text,
            image_version,
            layout_text,
            parse_source,
            dev_model,
            pack_crc_text,
            pack_sign_text,
            pack_sign_ok,
            ota_version_text: inner.ota_version_text.clone(),
            has_file: parse_ok,
            phase,
            progress: overall_progress(pc, device, ble_only),
            stage_text,
            elapsed_text,
            result_text,
            fail_reason,
            can_start: parse_ok
                && type_ready
                && version_ok
                && device_connected
                && !running
                && stale.is_none()
                && pack_sign_ok,
            can_stop: running,
            part_mismatch: (mismatch.is_some() || stale.is_some())
                && inner.parse_error.is_none()
                && !running
                && ota_phase != FirmwarePhase::Success
                && ota_phase != FirmwarePhase::Failed,
            force: inner.force,
            type_manual: inner
                .selected
                .as_ref()
                .is_some_and(|sel| sel.info.layout == header::HeaderLayout::Unknown),
            type_index: inner.selected.as_ref().map(manual_type_index).unwrap_or(0),
        }
    }

    /// 未自动识别时，由下拉框写入类型。下标 0 表示尚未选择。
    pub fn set_manual_type_index(&self, index: i32) {
        if self.is_running() {
            return;
        }
        let mut inner = self.inner.borrow_mut();
        let manual = inner
            .selected
            .as_ref()
            .is_some_and(|sel| sel.info.layout == header::HeaderLayout::Unknown);
        if !manual {
            return;
        }
        let current = inner.selected.as_ref().map(manual_type_index).unwrap_or(0);
        if current == index {
            return;
        }
        let device_iot = inner.device_iot_version;
        let device_software = inner.device_software.clone();
        let auto = inner.ota_version_auto;
        let picked = {
            let sel = inner.selected.as_mut().expect("manual file");
            if index <= 0 || index as usize > header::TYPE_NAMES.len() {
                sel.info.type_ready = false;
                sel.info.type_code = 0;
                sel.info.version = 0;
                None
            } else {
                sel.info.type_code = (index - 1) as u8;
                sel.info.type_ready = true;
                sel.info.version = 0;
                Some(sel.info.clone())
            }
        };
        let Some(info) = picked else {
            if auto {
                inner.ota_version_text.clear();
            }
            inner.stage_text = "请选择固件类型".into();
            inner.status_text = "未能自动识别，请手动选择类型".into();
            return;
        };
        if auto {
            inner.ota_version_text = auto_ota_version_text(&info, device_iot, &device_software);
        }
        inner.stage_text = "已验证，等待升级".into();
        inner.status_text.clear();
        inner.phase = FirmwarePhase::Ready;
        inner.result_text = "待升级".into();
        inner.fail_reason.clear();
    }

    pub fn pick_file(&self) -> bool {
        if self.is_running() {
            return false;
        }
        let picked = rfd::FileDialog::new()
            .add_filter("固件", &["bin", "img", "fw"])
            .add_filter("所有文件", &["*"])
            .set_title("选择升级固件")
            .pick_file();
        let Some(path) = picked else {
            return false;
        };
        self.load_path(&path);
        true
    }

    pub fn clear_file(&self) {
        if self.is_running() {
            return;
        }
        self.reset_ota_outcome();
        let mut inner = self.inner.borrow_mut();
        inner.selected = None;
        inner.parse_error = None;
        inner.ota_version_text.clear();
        inner.ota_version_auto = true;
        inner.phase = FirmwarePhase::Idle;
        inner.stage_text = "等待选择固件".into();
        inner.result_text = "—".into();
        inner.fail_reason.clear();
        inner.status_text.clear();
    }

    /// 校验后进入传输；返回任务给 BLE worker。失败时已写入界面原因。
    pub fn begin_upgrade(&self, device_connected: bool, encryption_ready: bool) -> Option<OtaJob> {
        if self.is_running() {
            return None;
        }
        {
            let mut inner = self.inner.borrow_mut();
            if inner.selected.is_none() {
                inner.phase = FirmwarePhase::Failed;
                inner.result_text = "升级失败".into();
                inner.fail_reason = "未选择有效固件".into();
                inner.status_text = inner.fail_reason.clone();
                return None;
            }
            if inner
                .selected
                .as_ref()
                .is_some_and(|sel| !sel.info.type_ready)
            {
                inner.phase = FirmwarePhase::Failed;
                inner.result_text = "升级失败".into();
                inner.fail_reason = "请先选择固件类型".into();
                inner.status_text = inner.fail_reason.clone();
                return None;
            }
            if !device_connected {
                inner.phase = FirmwarePhase::Failed;
                inner.result_text = "升级失败".into();
                inner.fail_reason = "未连接设备，无法开始升级".into();
                inner.status_text = inner.fail_reason.clone();
                return None;
            }
            if !encryption_ready {
                inner.phase = FirmwarePhase::Failed;
                inner.result_text = "升级失败".into();
                inner.fail_reason = "加密通道尚未完成，不能启动升级".into();
                inner.status_text = inner.fail_reason.clone();
                return None;
            }
            if parse_ota_version_text(&inner.ota_version_text).is_err() {
                inner.phase = FirmwarePhase::Failed;
                inner.result_text = "升级失败".into();
                inner.fail_reason =
                    "请填写料号版本号（IOT 整包读不到，需手填设备当前软件版本）".into();
                inner.status_text = inner.fail_reason.clone();
                return None;
            }
        }
        if let Some(reason) = self.version_precheck_reason() {
            self.fail_precheck(reason);
            return None;
        }
        let (firmware, firmware_type, version, layout) = {
            let inner = self.inner.borrow();
            let sel = inner.selected.as_ref()?;
            let mut version = parse_ota_version_text(&inner.ota_version_text).ok()?;
            if let Some(dev) = matching_device_version(
                sel.info.type_code,
                upgrade_compare_version(sel.info.version, &inner.ota_version_text),
                &inner.device_software,
                inner.device_iot_version,
            ) {
                version = wire_version_for_device(version, dev);
            }
            (
                sel.bytes.clone(),
                sel.info.type_code,
                version,
                sel.info.layout,
            )
        };
        let firmware = if layout == header::HeaderLayout::Le5010 {
            match ota_pack::prepare_le5010_image(&firmware) {
                Ok(packed) => {
                    if packed.len() != firmware.len() {
                        log::warn!(
                            target: "ble_gui::ota",
                            "LE5010 固件已补 XMODEM 尾包 CRC32：{} → {} 字节",
                            firmware.len(),
                            packed.len(),
                        );
                    }
                    Arc::<[u8]>::from(packed)
                }
                Err(reason) => {
                    self.fail_precheck(reason);
                    return None;
                }
            }
        } else {
            firmware
        };
        let job = OtaJob {
            firmware,
            firmware_type,
            version,
        };
        if let Ok(mut g) = self.ota.lock() {
            *g = OtaLive {
                running: true,
                cancel: false,
                phase: FirmwarePhase::Running,
                pc_percent: 0,
                device_percent: 0,
                ble_only: job.firmware_type == 0,
                stage_text: "准备升级".into(),
                result_text: String::new(),
                fail_reason: String::new(),
                status_text: String::new(),
                started_at: Some(Instant::now()),
                elapsed_frozen: None,
                request_disconnect: false,
                rescan_after_disconnect: false,
            };
        }
        Some(job)
    }

    /// 校验后进入 HTTP 升级；失败只改界面文案，不启动传输。
    pub fn begin_http_upgrade(
        &self,
        device_connected: bool,
        encryption_ready: bool,
        wifi_sta: bool,
        sta_ip: &str,
        link_status_valid: bool,
    ) -> Option<HttpOtaJob> {
        if self.is_running() {
            return None;
        }
        let job = self.begin_upgrade(device_connected, encryption_ready)?;
        let (model, sn, md5) = {
            let inner = self.inner.borrow();
            let model = inner.device_type.trim();
            let sn = inner.device_sn.trim();
            if model.is_empty() || model == "—" || sn.is_empty() || sn == "—" {
                drop(inner);
                self.fail_precheck("未读到设备机型或序列号，无法组 HTTP 升级命令");
                return None;
            }
            let sel = inner.selected.as_ref()?;
            (model.to_string(), sn.to_string(), sel.md5.clone())
        };
        let ifaces = lan::list_local_ipv4();
        let (local_ip, device_ip) = if link_status_valid {
            match check_http_lan(wifi_sta, sta_ip, &ifaces) {
                HttpNetCheck::Ok {
                    local_ip,
                    device_ip,
                } => (local_ip, device_ip),
                HttpNetCheck::WifiDown | HttpNetCheck::NoDeviceIp => {
                    self.fail_precheck(
                        "设备未连接 WiFi 或还没有 IP，请先配网并与电脑连到同一局域网",
                    );
                    return None;
                }
                HttpNetCheck::NotSameLan {
                    device_ip,
                    local_ips,
                } => {
                    self.fail_precheck(format_not_same_lan(device_ip, &local_ips));
                    return None;
                }
            }
        } else {
            (Ipv4Addr::UNSPECIFIED, Ipv4Addr::UNSPECIFIED)
        };
        if let Ok(mut g) = self.ota.lock() {
            g.stage_text = "准备 HTTP 升级".into();
        }
        Some(HttpOtaJob {
            firmware: job.firmware,
            firmware_type: job.firmware_type,
            version: job.version,
            md5,
            model,
            sn,
            local_ip,
            sta_ip: device_ip,
            force: self.inner.borrow().force,
        })
    }

    fn fail_precheck(&self, reason: impl Into<String>) {
        let reason = reason.into();
        if let Ok(mut g) = self.ota.lock() {
            g.running = false;
            g.phase = FirmwarePhase::Failed;
            g.result_text = "升级失败".into();
            g.fail_reason = reason.clone();
            g.stage_text = "升级失败".into();
            g.status_text = reason.clone();
            g.freeze_elapsed();
        }
        let mut inner = self.inner.borrow_mut();
        inner.phase = FirmwarePhase::Failed;
        inner.result_text = "升级失败".into();
        inner.fail_reason = reason.clone();
        inner.status_text = reason;
    }

    pub fn request_stop(&self) {
        if let Ok(mut g) = self.ota.lock() {
            if !g.running {
                return;
            }
            g.cancel = true;
            g.stage_text = "正在停止…".into();
        }
    }

    pub fn set_ota_version_text(&self, text: String) {
        if self.is_running() {
            return;
        }
        let mut inner = self.inner.borrow_mut();
        inner.ota_version_auto = false;
        inner.ota_version_text = text;
    }

    pub fn set_force(&self, force: bool) {
        if self.is_running() {
            return;
        }
        self.inner.borrow_mut().force = force;
    }

    fn version_precheck_reason(&self) -> Option<String> {
        let inner = self.inner.borrow();
        let sel = inner.selected.as_ref()?;
        version_not_newer_message(
            sel.info.type_code,
            upgrade_compare_version(sel.info.version, &inner.ota_version_text),
            &inner.device_software,
            inner.device_iot_version,
            inner.force,
        )
    }

    /// 连接后 1100 / 11000 段读到的机型、SN、软件版本。
    /// IOT 文件在用户未手改料号时，用设备当前版本自动填 xx99。
    pub fn apply_device_info(
        &self,
        summary: String,
        iot_version: Option<u32>,
        device_type: String,
        device_sn: String,
        device_software: Vec<(u16, u32)>,
    ) {
        let running = self.is_running();
        let mut inner = self.inner.borrow_mut();
        inner.device_version = if summary.is_empty() {
            "—".into()
        } else {
            summary
        };
        inner.device_type = if device_type.is_empty() {
            "—".into()
        } else {
            device_type
        };
        inner.device_sn = if device_sn.is_empty() {
            "—".into()
        } else {
            device_sn
        };
        inner.device_iot_version = iot_version;
        inner.device_software = device_software;
        if running {
            return;
        }
        if inner.ota_version_auto {
            if let Some(sel) = inner.selected.as_ref() {
                inner.ota_version_text = auto_ota_version_text(
                    &sel.info,
                    inner.device_iot_version,
                    &inner.device_software,
                );
            }
        }
    }

    fn load_path(&self, path: &Path) {
        self.reset_ota_outcome();
        match inspect_file(path) {
            Ok(selected) => {
                let mut inner = self.inner.borrow_mut();
                inner.ota_version_auto = true;
                inner.ota_version_text = auto_ota_version_text(
                    &selected.info,
                    inner.device_iot_version,
                    &inner.device_software,
                );
                let ready = selected.info.type_ready;
                inner.selected = Some(selected);
                inner.parse_error = None;
                inner.phase = FirmwarePhase::Ready;
                if ready {
                    inner.stage_text = "已验证，等待升级".into();
                    inner.result_text = "待升级".into();
                    inner.status_text.clear();
                } else {
                    inner.stage_text = "请选择固件类型".into();
                    inner.result_text = "待选择类型".into();
                    inner.status_text = "未能自动识别，请手动选择类型".into();
                }
                inner.fail_reason.clear();
            }
            Err(err) => {
                let mut inner = self.inner.borrow_mut();
                inner.selected = None;
                inner.ota_version_text.clear();
                inner.ota_version_auto = true;
                inner.parse_error = Some(err.clone());
                inner.phase = FirmwarePhase::Failed;
                inner.stage_text = "识别失败".into();
                inner.result_text = "无法使用".into();
                inner.fail_reason = err.clone();
                inner.status_text = err;
            }
        }
    }
}

fn inspect_file(path: &Path) -> Result<SelectedFile, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("无法读取文件：{e}"))?;
    let size = meta.len();
    if size > FIRMWARE_MAX_BYTES {
        return Err(format!(
            "文件过大（{}），上限 {} MB",
            format_size(size),
            FIRMWARE_MAX_BYTES / (1024 * 1024)
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("无法读取文件：{e}"))?;
    let info = classify(size, &bytes)?;
    let md5 = hex::encode(Md5::digest(&bytes));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    Ok(SelectedFile {
        path: path.to_path_buf(),
        name,
        size,
        md5,
        info,
        bytes: Arc::from(bytes.into_boxed_slice()),
    })
}

fn manual_type_index(sel: &SelectedFile) -> i32 {
    if sel.info.layout == header::HeaderLayout::Unknown && sel.info.type_ready {
        i32::from(sel.info.type_code) + 1
    } else {
        0
    }
}

fn auto_ota_version_text(
    info: &FirmwareInfo,
    device_iot: Option<u32>,
    device_software: &[(u16, u32)],
) -> String {
    if !info.type_ready {
        return String::new();
    }
    if let Some(dev) =
        matching_device_version(info.type_code, info.version, device_software, device_iot)
    {
        return part_number_wire(dev).to_string();
    }
    if info.version != 0 {
        return part_number_wire(info.version).to_string();
    }
    if info.type_code == 0 {
        if let Some(v) = device_iot {
            return part_number_wire(v).to_string();
        }
        return IOT_DEFAULT_OTA_VERSION.to_string();
    }
    String::new()
}

fn upgrade_compare_version(file_version: u32, ota_version_text: &str) -> u32 {
    if file_version != 0 {
        file_version
    } else {
        parse_ota_version_text(ota_version_text).unwrap_or(0)
    }
}

fn matching_device_version(
    file_type: u8,
    file_version: u32,
    device_software: &[(u16, u32)],
    device_iot: Option<u32>,
) -> Option<u32> {
    if file_type == 0 {
        return device_iot.or_else(|| {
            device_software
                .iter()
                .find(|(type_code, _)| *type_code == 0)
                .map(|(_, version)| *version)
        });
    }
    if file_version == 0 {
        return None;
    }
    let file_boot = header::software_is_boot(u16::from(file_type), file_version);
    device_software
        .iter()
        .filter(|(type_code, version)| {
            header::software_base_type(*type_code) == file_type
                && header::software_is_boot(*type_code, *version) == file_boot
                && same_part_family(*version, file_version)
        })
        .map(|(_, version)| *version)
        .next()
}

/// 与设备 HTTP OTA 下载前判断同语义：同一产品线内，未强制则要求版本更高。
/// 新料号（≥1000000）按 `/10000` 和 `%10000`；旧料号按 `/100` 和 `%100`。
fn version_not_newer_message(
    file_type: u8,
    new_version: u32,
    device_software: &[(u16, u32)],
    device_iot: Option<u32>,
    force: bool,
) -> Option<String> {
    if new_version == 0 {
        return None;
    }
    let old_version = matching_device_version(file_type, new_version, device_software, device_iot)?;
    if !same_part_family(new_version, old_version) {
        return None;
    }
    if force || part_revision(new_version) > part_revision(old_version) {
        return None;
    }
    Some(format!(
        "当前版本 {old_version} 不低于固件 {new_version}，未勾选强制升级。同版本或降级请先勾选「强制升级」。"
    ))
}

/// ARM / DSP / BMS：设备上报了同类（含 BOOT 对 BOOT）版本时，按新/旧料号规则核对产品线。
fn part_mismatch_message(
    file_type: u8,
    file_version: u32,
    device_software: &[(u16, u32)],
) -> Option<String> {
    if !matches!(file_type, 1 | 2 | 3) {
        return None;
    }
    let file_boot = header::software_is_boot(u16::from(file_type), file_version);
    let peers: Vec<u32> = device_software
        .iter()
        .filter(|(type_code, version)| {
            header::software_base_type(*type_code) == file_type
                && header::software_is_boot(*type_code, *version) == file_boot
        })
        .map(|(_, version)| *version)
        .collect();
    if peers.is_empty() {
        return None;
    }
    if peers
        .iter()
        .any(|version| same_part_family(*version, file_version))
    {
        return None;
    }
    let name = header::format_software_name(u16::from(file_type), file_version);
    let device_list = peers
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("、");
    Some(format!(
        "料号不匹配：固件 {name} {file_version} 与设备当前 {device_list} 不是同一产品线，请确认后再升级"
    ))
}

fn parse_ota_version_text(text: &str) -> Result<u32, String> {
    let trimmed = text.trim().replace([' ', '_', ',', '-'], "");
    if trimmed.is_empty() {
        return Err("版本号为空".into());
    }
    let value = trimmed
        .parse::<u32>()
        .map_err(|_| "版本号须为数字，例如 100620109".to_string())?;
    if value == 0 {
        return Err("版本号不能为 0".into());
    }
    Ok(value)
}

fn format_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    if bytes >= MB {
        format!("{:.2} MB  （{bytes} 字节）", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB  （{bytes} 字节）", bytes as f64 / KB as f64)
    } else {
        format!("{bytes} 字节")
    }
}

fn elapsed_display(live: &OtaLive) -> String {
    let Some(start) = live.started_at else {
        return String::new();
    };
    format_elapsed(live.elapsed_frozen.unwrap_or_else(|| start.elapsed()))
}

fn format_elapsed(duration: Duration) -> String {
    let secs = duration.as_secs();
    let hours = secs / 3600;
    let minutes = (secs % 3600) / 60;
    let seconds = secs % 60;
    if hours > 0 {
        format!("用时 {hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("用时 {minutes}:{seconds:02}")
    }
}

/// IOT 自升级进度等于蓝牙进度；子设备则蓝牙与 CAN 各占一半。
fn overall_progress(pc_percent: i32, device_percent: i32, ble_only: bool) -> i32 {
    if ble_only {
        pc_percent.clamp(0, 100)
    } else {
        (pc_percent.clamp(0, 100) + device_percent.clamp(0, 100)) / 2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_version_rejects_empty_and_zero() {
        assert!(parse_ota_version_text("").is_err());
        assert!(parse_ota_version_text("0").is_err());
        assert_eq!(parse_ota_version_text("100620109").unwrap(), 100620109);
        assert_eq!(parse_ota_version_text(" 100_620_109 ").unwrap(), 100620109);
        assert_eq!(overall_progress(40, 0, true), 40);
        assert_eq!(overall_progress(40, 0, false), 20);
        assert_eq!(overall_progress(100, 0, true), 100);
        assert_eq!(overall_progress(100, 100, false), 100);
        assert_eq!(format_elapsed(Duration::from_secs(0)), "用时 0:00");
        assert_eq!(format_elapsed(Duration::from_secs(65)), "用时 1:05");
        assert_eq!(format_elapsed(Duration::from_secs(3661)), "用时 1:01:01");
    }

    #[test]
    fn auto_fill_uses_last_two_digits_99() {
        let mut info = FirmwareInfo {
            layout: header::HeaderLayout::Packed8,
            type_code: 1,
            version: 100650103,
            image_size: 1,
            crc32: 0,
            dev_model: String::new(),
            esp_version: String::new(),
            parse_source: String::new(),
            type_ready: true,
        };
        assert_eq!(auto_ota_version_text(&info, None, &[]), "100650199");
        info.version = 0;
        info.type_code = 0;
        info.layout = header::HeaderLayout::IotRaw;
        assert_eq!(
            auto_ota_version_text(&info, Some(100600108), &[]),
            "100600199"
        );
        assert_eq!(
            auto_ota_version_text(&info, None, &[]),
            IOT_DEFAULT_OTA_VERSION.to_string()
        );
        info.layout = header::HeaderLayout::Packed8;
        info.type_code = 2;
        info.version = 100620311;
        assert_eq!(
            auto_ota_version_text(&info, None, &[(2, 100620205)]),
            "100620299"
        );
    }

    #[test]
    fn arm_dsp_bms_mismatch_only_when_device_has_same_kind() {
        assert!(part_mismatch_message(1, 100650103, &[]).is_none());
        assert!(part_mismatch_message(1, 100650103, &[(1, 100650108)]).is_none());
        let msg = part_mismatch_message(1, 100650103, &[(1, 200650108)]).unwrap();
        assert!(msg.contains("料号不匹配"));
        assert!(msg.contains("200650108"));
        // BOOT 只和 BOOT 比，设备只有 APP 时不提示
        assert!(part_mismatch_message(1, 100650100, &[(1, 100650103)]).is_none());
        let boot_msg = part_mismatch_message(1, 100650100, &[(1, 200650100)]).unwrap();
        assert!(boot_msg.contains("ARM-BOOT"));
        assert!(part_mismatch_message(3, 8026103, &[(3, 8026108)]).is_none());
        assert!(part_mismatch_message(3, 8026103, &[(3, 9026108)]).is_some());
        assert!(part_mismatch_message(0, 100600108, &[(0, 200600108)]).is_none());
        assert!(part_mismatch_message(2, 100620311, &[(2, 100620205)]).is_none());
        assert!(part_mismatch_message(2, 100620311, &[(2, 100630205)]).is_some());
    }

    #[test]
    fn force_skips_not_newer_precheck() {
        let device = [(1u16, 100650108u32)];
        let msg = version_not_newer_message(1, 100650103, &device, None, false).unwrap();
        assert!(msg.contains("强制升级"));
        assert!(version_not_newer_message(1, 100650103, &device, None, true).is_none());
        assert!(version_not_newer_message(1, 100650108, &device, None, false).is_some());
        assert!(version_not_newer_message(1, 100650109, &device, None, false).is_none());
        assert!(version_not_newer_message(1, 100650103, &[], None, false).is_none());
        assert!(version_not_newer_message(0, 100600108, &[], Some(100600108), false).is_some());
        assert!(version_not_newer_message(0, 100600109, &[], Some(100600108), false).is_none());
        assert!(version_not_newer_message(2, 100620311, &[(2, 100620205)], None, false).is_none());
        assert!(version_not_newer_message(2, 100620205, &[(2, 100620311)], None, false).is_some());
        assert!(version_not_newer_message(2, 100620205, &[(2, 100620311)], None, true).is_none());
    }
}
