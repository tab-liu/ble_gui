//! 全局常量与共享应用上下文。
//!
//! [`AppContext`] 是 UI 线程上的「服务总线」：克隆成本低（内部 `Rc`/`Arc`），
//! 各页面 `wire` 闭包捕获它即可调用 BLE / Modbus / 持久化。
//!
//! 查询/配置的 **UI 状态** 放在本模块（[`query`] / [`device_config`]），
//! 不再由 `pages` 拥有，避免 state → pages 反向依赖。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use log::warn;
use slint::{Model, ModelRc, VecModel};

use crate::services::ble::BleService;
use crate::services::ble::modbus::{parse_register_address, stored_value_type};
use crate::services::ble_favorites::{self, FavoriteDevice};
use crate::services::device_config_store;
use crate::services::display::DisplayService;
use crate::services::firmware::FirmwareService;
use crate::services::modbus::ModbusService;
use crate::services::modbus_catalog::{CatalogOverride, CatalogState};
use crate::services::modbus_query_store;
use crate::services::theme::ThemeService;
use crate::ui::MainWindow;

pub mod device_config;
pub mod query;
pub mod wifi_provision;

pub use crate::services::ble::AppPage;
pub use device_config::DeviceConfigState;
pub use query::ModbusQueryState;

/// UI 线程可变状态（查询标签、设备配置分组等）。
pub struct AppState {
    pub modbus_query: ModbusQueryState,
    pub device_config: DeviceConfigState,
}

/// 可克隆的应用上下文；跨页面共享服务与状态句柄。
#[derive(Clone)]
pub struct AppContext {
    pub state: Rc<RefCell<AppState>>,
    pub catalog: Rc<RefCell<CatalogState>>,
    pub ble: BleService,
    pub display: DisplayService,
    pub modbus: ModbusService,
    pub firmware: FirmwareService,
    pub theme: ThemeService,
    /// 收藏设备（可跨线程读取，供 BLE UI 刷新钩子使用）。
    pub favorites: Arc<Mutex<Vec<FavoriteDevice>>>,
    /// 启动时恢复的 Modbus 标签页索引（来自持久化配置）。
    pub initial_modbus_tab: i32,
    /// 启动时恢复的设备配置分组索引。
    pub initial_device_config_group: i32,
}

impl AppContext {
    pub fn new() -> Self {
        let modbus = ModbusService::new();
        let modbus_live = modbus.shared_live();
        let query_live = modbus.shared_query_live();
        let query_generation = modbus.shared_query_poll_generation();

        let (tabs, initial_modbus_tab) = match modbus_query_store::load() {
            Some(loaded) => (query::tabs_from_schema(loaded.tabs), loaded.active_tab),
            None => (
                Rc::new(VecModel::from(vec![ModbusQueryState::empty_tab(
                    "默认分组",
                )])),
                0,
            ),
        };

        let (config_groups, config_builtin, initial_device_config_group) =
            match device_config_store::load() {
                Some(loaded) => {
                    let groups = device_config::groups_from_schema(loaded.groups);
                    let max_group = groups.row_count().saturating_sub(1) as i32;
                    let active = loaded.active_group.clamp(0, max_group);
                    (groups, DeviceConfigState::sample_builtin(), active)
                }
                None => (
                    DeviceConfigState::sample_groups(),
                    DeviceConfigState::sample_builtin(),
                    0,
                ),
            };

        let ota = crate::services::firmware::new_shared_ota();
        let mut catalog = CatalogState::load();
        catalog.seed_from_live(&live_overrides(&tabs, &config_groups));
        Self {
            state: Rc::new(RefCell::new(AppState {
                modbus_query: ModbusQueryState::new(tabs),
                device_config: DeviceConfigState::new(config_groups, config_builtin),
            })),
            catalog: Rc::new(RefCell::new(catalog)),
            ble: BleService::new(modbus_live, query_live, query_generation, ota.clone()),
            display: DisplayService::new(),
            modbus,
            firmware: FirmwareService::new(ota),
            theme: ThemeService::new(),
            favorites: Arc::new(Mutex::new(ble_favorites::load())),
            initial_modbus_tab,
            initial_device_config_group,
        }
    }

    pub fn live_catalog_overrides(&self) -> Vec<CatalogOverride> {
        let st = self.state.borrow();
        live_overrides(&st.modbus_query.tabs, &st.device_config.groups)
    }

    pub fn bind_modbus_tabs(&self, ui: &MainWindow) {
        let tabs = self.state.borrow().modbus_query.tabs.clone();
        ui.set_modbus_tabs(ModelRc::new(tabs));
    }

    pub fn toggle_favorite(&self, address: &str, name: &str) -> bool {
        let Ok(mut favorites) = self.favorites.lock() else {
            return false;
        };
        let changed = if ble_favorites::contains(&favorites, address) {
            ble_favorites::remove(&mut favorites, address)
        } else {
            ble_favorites::upsert(&mut favorites, address, name)
        };
        if changed {
            if let Err(e) = ble_favorites::save(&favorites) {
                warn!(target: "ble_gui::favorites", "保存收藏失败: {e}");
            }
        }
        changed
    }

    pub fn favorite_name(&self, address: &str) -> Option<String> {
        self.favorites.lock().ok().and_then(|favorites| {
            favorites
                .iter()
                .find(|d| ble_favorites::addresses_equal(&d.address, address))
                .map(|d| d.name.clone())
        })
    }
}

fn live_overrides(
    tabs: &Rc<VecModel<crate::ui::ModbusTab>>,
    groups: &Rc<VecModel<crate::ui::DeviceConfigGroup>>,
) -> Vec<CatalogOverride> {
    let mut items = Vec::new();
    for i in 0..tabs.row_count() {
        let Some(tab) = tabs.row_data(i) else {
            continue;
        };
        for j in 0..tab.items.row_count() {
            let Some(item) = tab.items.row_data(j) else {
                continue;
            };
            if let Some(over) = override_from_query(&item) {
                items.push(over);
            }
        }
    }
    for i in 0..groups.row_count() {
        let Some(group) = groups.row_data(i) else {
            continue;
        };
        if group.builtin {
            continue;
        }
        for j in 0..group.items.row_count() {
            let Some(item) = group.items.row_data(j) else {
                continue;
            };
            if let Ok(start) = parse_register_address(item.register.as_str()) {
                items.push(CatalogOverride {
                    start,
                    count: item.register_count.clamp(1, 125) as u16,
                    name: item.name.to_string(),
                    value_type: stored_value_type(item.value_type).to_string(),
                    scale: 0,
                });
            }
        }
    }
    items
}

fn override_from_query(item: &crate::ui::ModbusQueryItem) -> Option<CatalogOverride> {
    let start = parse_register_address(item.register.as_str()).ok()?;
    Some(CatalogOverride {
        start,
        count: item.register_count.clamp(1, 125) as u16,
        name: item.name.to_string(),
        value_type: stored_value_type(item.value_type).to_string(),
        scale: item.scale.max(1),
    })
}
