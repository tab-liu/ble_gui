//! 服务层：与 UI 解耦的业务能力。
//!
//! | 子模块 | 说明 |
//! |--------|------|
//! | [`ble`] | 蓝牙扫描/连接/加密/Modbus 轮询 / OTA worker |
//! | [`modbus`] | UI 可读的仪表板与查询轮询共享快照 |
//! | [`poll_sync`] | 根据当前页面把轮询策略推给 worker |
//! | [`modbus_query_store`] | Modbus 查询页 TOML 持久化 |
//! | [`modbus_catalog`] | 内部寄存器变量表：按地址/分类/搜索选择 |
//! | [`device_config_store`] | 设备配置自定义分组 TOML 持久化 |
//! | [`wifi_cred_store`] | 配网用过的 WiFi SSID/密码 |
//! | [`config_dir`] | 本机配置目录（各 TOML 共用） |
//! | [`wifi_scan`] | 本机附近 WiFi 扫描（Windows / macOS / Linux，仅 2.4G） |
//! | [`ble_favorites`] | 收藏设备列表 |
//! | [`theme`] | 明暗主题 |
//! | [`firmware`] | 固件升级：选文件、识别头、BLE XMODEM 或本机 HTTP + `00 09` |
//! | [`display`] | 磁吸屏：经 DispHost 下发 0x80/0x81，并让它发快速配对 |

pub mod ble;
pub mod ble_favorites;
pub mod display;
pub mod config_dir;
pub mod device_config_store;
pub mod firmware;
pub mod modbus;
pub mod modbus_catalog;
pub mod modbus_query_store;
pub mod poll_sync;
pub mod theme;
pub mod wifi_cred_store;
pub mod wifi_scan;
