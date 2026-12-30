//! 设备配置页：固定「常用」+ 可编辑灵活分组。
//!
//! # 设计要点
//!
//! - **常用**（`builtin=true`）：schema 在 [`crate::services::ble::modbus::BUILTIN_SETTINGS`]，
//!   不可删改名。含服务器地址枚举，以及 12170 绑定触发（位域 RMW，默认设备绑定 enable）。
//!   广播名 HA1 开头时不可写「设备绑定」，并机排序仍可写。  
//!   常用页含 WiFi 配网：写 12002/12018/12050，轮询 11018 链路与 11108 当前 SSID。  
//! - **自定义分组**：整寄存器表单（文本/数值），TOML 持久化见
//!   [`crate::services::device_config_store`]。  
//! - **读写分离**：轮询只改「读回」字段，不覆盖「设置」输入框。  
//! - 常用项与 UI 共用同一 model，只 `set_row_data`，避免 ComboBox 被整表重建冲掉。  
//! - 与查询页共用 `QueryPollSnapshot`，目标为 [`QueryPollTarget::DeviceConfig`]。

use std::rc::Rc;

use log::{debug, warn};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::pages::wifi_provision;
use crate::services::ble::modbus::{
    bind_option_standalone_only, bind_trigger_field, builtin_bind_supported,
    encode_write_value, enum_index_for_value, integer_debug_hex, is_parallel_ha1_device,
    is_wifi_poll_index, parse_register_address, value_type_from_index, value_type_to_index,
    BuiltinSettingDef,
    BUILTIN_CONFIG_SLAVE_ID, BUILTIN_SETTINGS,
};
use crate::services::device_config_store;
use crate::services::modbus::QueryPollTarget;
use crate::services::poll_sync::sync_poll_policy;
use crate::state::device_config::custom_groups_to_schema;
use crate::state::{AppContext, AppPage};
use crate::ui::kinds;
use crate::ui::{
    BuiltinConfigItem, BuiltinControl, ConfigWidget, DeviceConfigGroup, DeviceConfigItem,
    MainWindow, ModbusQueryLayoutRow, RegValueType,
};

fn empty_read() -> (SharedString, SharedString, SharedString, i32) {
    ("—".into(), "—".into(), "".into(), 14)
}

fn result_hex_for(result: &str, value_type: RegValueType) -> SharedString {
    integer_debug_hex(result, value_type, 1).into()
}

fn result_font_size(char_count: usize) -> i32 {
    match char_count {
        0..=6 => 16,
        7..=12 => 14,
        13..=20 => 12,
        _ => 11,
    }
}

fn display_for_config(result: &str, widget_kind: ConfigWidget) -> SharedString {
    if widget_kind == ConfigWidget::Switch {
        match result.trim() {
            "1" | "true" => "开".into(),
            "0" | "false" => "关".into(),
            other if other.is_empty() || other == "—" => "—".into(),
            other => other.into(),
        }
    } else {
        result.into()
    }
}

fn display_for_builtin_widget(result: &str, widget: BuiltinControl) -> SharedString {
    display_for_config(
        result,
        if widget == BuiltinControl::Switch {
            ConfigWidget::Switch
        } else {
            ConfigWidget::Text
        },
    )
}

fn display_for_builtin_result(result: &str, def: &BuiltinSettingDef) -> SharedString {
    display_for_builtin_widget(result, def.widget)
}

fn builtin_availability(
    def: &BuiltinSettingDef,
    connected: bool,
    device_name: &str,
    write_value: &str,
) -> (bool, SharedString) {
    if def.id == "device_bind" {
        let enabled = builtin_bind_supported(connected, device_name, write_value);
        let hint = if connected
            && bind_option_standalone_only(write_value)
            && is_parallel_ha1_device(device_name)
        {
            "并机(HA1)设备不支持设备绑定".into()
        } else {
            "".into()
        };
        (enabled, hint)
    } else {
        (connected, "".into())
    }
}

fn apply_builtin_availability_in_place(ctx: &AppContext) {
    let snap = ctx.ble.snapshot();
    let connected = ctx.ble.is_connected();
    let st = ctx.state.borrow();
    for i in 0..st.device_config.builtin_items.row_count() {
        let Some(def) = BUILTIN_SETTINGS.get(i) else {
            continue;
        };
        let Some(mut item) = st.device_config.builtin_items.row_data(i) else {
            continue;
        };
        let (write_enabled, disabled_hint) =
            builtin_availability(def, connected, &snap.device_name, item.write_value.as_str());
        if item.write_enabled != write_enabled || item.disabled_hint != disabled_hint {
            item.write_enabled = write_enabled;
            item.disabled_hint = disabled_hint;
            st.device_config.builtin_items.set_row_data(i, item);
        }
    }
}

fn refresh_builtin_enum_index(item: &mut BuiltinConfigItem, options: &[(&str, &str)]) {
    item.enum_index = enum_index_for_value(item.write_value.as_str(), options);
}

fn is_builtin_group(ctx: &AppContext, group_index: usize) -> bool {
    ctx.state
        .borrow()
        .device_config
        .groups
        .row_data(group_index)
        .map(|g| g.builtin)
        .unwrap_or(false)
}

fn clear_config_form(ui: &MainWindow) {
    ui.set_show_add_config_form(false);
    ui.set_editing_config_index(-1);
    ui.set_config_form_name("".into());
    ui.set_config_form_register("".into());
    ui.set_config_form_value_type_index(0);
    ui.set_config_form_register_count("1".into());
}

fn tab_item_width(title: &str) -> f32 {
    (title.chars().count() as f32 * 7.5 + 24.0).max(72.0)
}

fn compute_group_tab_rows(
    groups: &Rc<VecModel<DeviceConfigGroup>>,
    width: f32,
) -> Vec<ModbusQueryLayoutRow> {
    let width = width.max(80.0);
    let mut rows: Vec<Vec<i32>> = Vec::new();
    let mut current: Vec<i32> = Vec::new();
    let mut used = 0.0;
    for i in 0..groups.row_count() {
        let title = groups
            .row_data(i)
            .map(|g| g.title.to_string())
            .unwrap_or_default();
        let w = tab_item_width(&title);
        let extra = if current.is_empty() { w } else { 6.0 + w };
        if !current.is_empty() && used + extra > width {
            rows.push(std::mem::take(&mut current));
            current.push(i as i32);
            used = w;
        } else {
            current.push(i as i32);
            used += extra;
        }
    }
    if !current.is_empty() {
        rows.push(current);
    }
    rows.into_iter()
        .map(|indices| ModbusQueryLayoutRow {
            indices: ModelRc::new(VecModel::from(indices)),
        })
        .collect()
}

fn sync_tab_strip_layout(ui: &MainWindow, ctx: &AppContext) {
    let st = ctx.state.borrow();
    let width = st.device_config.tab_strip_width;
    let rows = compute_group_tab_rows(&st.device_config.groups, width);
    drop(st);
    ui.set_config_tab_layout_rows(ModelRc::new(VecModel::from(rows)));
}

/// 按当前窗口宽度重算分组标签换行（刚进页时 `changed width` 不会触发）。
pub fn sync_layout_from_window(ui: &MainWindow, ctx: &AppContext) {
    const TAB_WINDOW_CHROME: f32 = 176.0;
    let window = ui.window();
    let scale = window.scale_factor().max(0.01);
    let win_w = window.size().width as f32 / scale;
    if win_w >= 72.0 + TAB_WINDOW_CHROME {
        ctx.state.borrow_mut().device_config.tab_strip_width =
            (win_w - TAB_WINDOW_CHROME).max(80.0);
    }
    sync_tab_strip_layout(ui, ctx);
}

fn items_vec(group: &DeviceConfigGroup) -> Vec<DeviceConfigItem> {
    (0..group.items.row_count())
        .filter_map(|i| group.items.row_data(i))
        .collect()
}

fn sync_active_to_ui(ui: &MainWindow, ctx: &AppContext) {
    let group_index = ui.get_active_config_group() as usize;
    let st = ctx.state.borrow();
    let Some(group) = st.device_config.groups.row_data(group_index) else {
        ui.set_active_config_items(ModelRc::new(VecModel::from(Vec::<DeviceConfigItem>::new())));
        ui.set_active_group_slave_id("0".into());
        return;
    };
    ui.set_active_group_slave_id(group.slave_id.clone());
    if group.builtin {
        drop(st);
        apply_builtin_availability_in_place(ctx);
        let model = ctx.state.borrow().device_config.builtin_items.clone();
        ui.set_builtin_config_items(ModelRc::new(model));
        ui.set_active_config_items(ModelRc::new(VecModel::from(Vec::<DeviceConfigItem>::new())));
    } else {
        let items = items_vec(&group);
        drop(st);
        ui.set_active_config_items(ModelRc::new(VecModel::from(items)));
    }
}

fn write_group_items(
    ctx: &AppContext,
    group_index: usize,
    slave_id: SharedString,
    title: SharedString,
    builtin: bool,
    items: Vec<DeviceConfigItem>,
) {
    let st = ctx.state.borrow();
    st.device_config.groups.set_row_data(
        group_index,
        DeviceConfigGroup {
            title,
            slave_id,
            builtin,
            items: ModelRc::new(VecModel::from(items)),
        },
    );
}

/// BLE 连接态或设备名变化时刷新常用项可用性（如 HA1 并机禁用绑定）。
/// 只就地改 `write_enabled`，不重建 model，避免 ComboBox 无法点选。
pub fn refresh_builtin_availability(ui: &MainWindow, ctx: &AppContext) {
    apply_builtin_availability_in_place(ctx);
    if !ctx.ble.is_connected() {
        ctx.state
            .borrow_mut()
            .device_config
            .wifi
            .reset_on_disconnect();
    }
    wifi_provision::refresh_wifi_status(ui, ctx);
}

fn touch_poll_policy(ui: &MainWindow, ctx: &AppContext) {
    if ctx.ble.ui_page() == AppPage::DeviceConfig {
        sync_poll_policy(ui, ctx);
    }
}

fn persist_device_config(ctx: &AppContext, ui: &MainWindow) {
    let groups = ctx.state.borrow().device_config.groups.clone();
    let active = ui.get_active_config_group();
    let custom = custom_groups_to_schema(&groups);
    if let Err(e) = device_config_store::save(&custom, active, groups.row_count()) {
        warn!(
            target: "ble_gui::config_store",
            "保存设备配置失败: {e}",
        );
    }
}

/// 把最近一次写寄存器结果反映到仍显示「写入中…」的配置项。
pub fn apply_write_feedback(ui: &MainWindow, ctx: &AppContext) {
    let (busy, seq, ok, address, message) = ctx
        .modbus
        .shared_live()
        .lock()
        .map(|l| {
            (
                l.write_busy,
                l.write_seq,
                l.last_write_ok,
                l.last_write_address,
                l.last_write_message.clone(),
            )
        })
        .unwrap_or_default();
    if busy || seq == 0 {
        return;
    }

    let status: SharedString = if ok {
        "已写入".into()
    } else if message.is_empty() {
        "写入失败".into()
    } else {
        message.into()
    };

    let st = ctx.state.borrow();
    let mut builtin_changed = false;
    for i in 0..st.device_config.builtin_items.row_count() {
        let Some(mut item) = st.device_config.builtin_items.row_data(i) else {
            continue;
        };
        if item.status.as_str() != "写入中…" {
            continue;
        }
        let Some(def) = BUILTIN_SETTINGS.get(i) else {
            continue;
        };
        if def.register != address {
            continue;
        }
        item.status = status.clone();
        st.device_config.builtin_items.set_row_data(i, item);
        builtin_changed = true;
    }

    let group_index = ui.get_active_config_group() as usize;
    let builtin_group = st
        .device_config
        .groups
        .row_data(group_index)
        .map(|g| g.builtin)
        .unwrap_or(false);
    if builtin_group {
        drop(st);
        let _ = builtin_changed;
        return;
    }
    let Some(group) = st.device_config.groups.row_data(group_index) else {
        return;
    };
    let mut items = items_vec(&group);
    let title = group.title.clone();
    let slave_id = group.slave_id.clone();
    let builtin = group.builtin;
    drop(st);

    let mut changed = false;
    for item in &mut items {
        if item.status.as_str() != "写入中…" {
            continue;
        }
        let Ok(item_addr) = parse_register_address(&item.register.to_string()) else {
            continue;
        };
        if item_addr != address {
            continue;
        }
        item.status = status.clone();
        changed = true;
    }
    if changed {
        write_group_items(ctx, group_index, slave_id, title, builtin, items);
        sync_active_to_ui(ui, ctx);
    }
}

/// 将 worker 轮询结果合并到设备配置读回（不覆盖 write_value）。
pub fn apply_config_poll_results(ui: &MainWindow, ctx: &AppContext) {
    let snapshot = ctx
        .modbus
        .shared_query_live()
        .lock()
        .map(|s| s.clone())
        .unwrap_or_default();

    if snapshot.items.is_empty() {
        if !ctx.ble.is_connected() {
            reset_config_readback(ui, ctx);
        }
        return;
    }

    let QueryPollTarget::DeviceConfig {
        group_index,
        builtin,
    } = snapshot.target
    else {
        return;
    };

    let active = ui.get_active_config_group() as usize;
    if group_index != active {
        debug!(
            target: "ble_gui::config_ui",
            "apply 跳过: 快照组 {group_index} != 当前组 {active}",
        );
        return;
    }

    if builtin {
        for r in &snapshot.items {
            if is_wifi_poll_index(r.item_index) {
                wifi_provision::apply_wifi_poll_item(ctx, r);
                continue;
            }
            let st = ctx.state.borrow();
            let Some(mut item) = st.device_config.builtin_items.row_data(r.item_index) else {
                continue;
            };
            let new_status: SharedString = r.status.label().into();
            let new_display = BUILTIN_SETTINGS
                .get(r.item_index)
                .map(|def| display_for_builtin_result(&r.result, def))
                .unwrap_or_else(|| display_for_builtin_widget(&r.result, item.widget_kind));
            let new_hex = BUILTIN_SETTINGS
                .get(r.item_index)
                .map(|def| integer_debug_hex(&r.result, def.value_type, 1).into())
                .unwrap_or_else(|| result_hex_for(&r.result, item.value_type));
            let keep_write_fail = item.status.as_str().contains("失败");
            if item.awaiting
                || item.status != new_status
                || item.result_display != new_display
                || item.result_hex != new_hex
            {
                item.awaiting = false;
                if !keep_write_fail {
                    item.status = new_status;
                }
                item.result_display = new_display;
                item.result_hex = new_hex;
                if !item.dirty {
                    if let Some(def) = BUILTIN_SETTINGS.get(r.item_index) {
                        if def.widget == BuiltinControl::Choice
                            && def.id != "device_bind"
                            && def.field.is_none()
                            && !r.result.trim().is_empty()
                        {
                            let idx = enum_index_for_value(&r.result, def.enum_options);
                            if idx >= 0 {
                                item.write_value = r.result.clone().into();
                                item.enum_index = idx;
                            }
                        }
                    }
                }
                st.device_config
                    .builtin_items
                    .set_row_data(r.item_index, item);
            }
        }
        wifi_provision::advance_wifi_phase(ctx);
        wifi_provision::refresh_wifi_status(ui, ctx);
        return;
    }

    let st = ctx.state.borrow();
    let Some(group) = st.device_config.groups.row_data(group_index) else {
        return;
    };
    let mut items = items_vec(&group);
    let title = group.title.clone();
    let slave_id = group.slave_id.clone();
    let group_builtin = group.builtin;
    drop(st);

    let mut changed = false;
    for r in &snapshot.items {
        let Some(item) = items.get_mut(r.item_index) else {
            continue;
        };
        let new_status: SharedString = r.status.label().into();
        let new_result: SharedString = r.result.clone().into();
        let new_hex = result_hex_for(&new_result, item.value_type);
        let keep_write_fail = item.status.as_str().contains("失败");
        if item.awaiting || item.status != new_status || item.result != new_result || item.result_hex != new_hex {
            item.awaiting = false;
            if !keep_write_fail {
                item.status = new_status;
            }
            item.result = new_result.clone();
            item.result_display = display_for_config(&new_result, item.widget_kind);
            item.result_hex = new_hex;
            item.result_font_size = result_font_size(new_result.chars().count());
            changed = true;
        }
    }

    if !changed {
        return;
    }

    write_group_items(ctx, group_index, slave_id, title, group_builtin, items);
    sync_active_to_ui(ui, ctx);
}

/// 断开后清掉全部读回。未写入的设置草稿保留；从设备带回的常用选项恢复成默认项。
fn reset_config_readback(ui: &MainWindow, ctx: &AppContext) {
    let (empty_result, empty_display, empty_hex, font) = empty_read();
    {
        let st = ctx.state.borrow();
        for i in 0..st.device_config.builtin_items.row_count() {
            let Some(mut item) = st.device_config.builtin_items.row_data(i) else {
                continue;
            };
            let mut changed = false;
            if !item.awaiting {
                item.awaiting = true;
                item.status = "等待读取".into();
                item.result_display = empty_display.clone();
                item.result_hex = empty_hex.clone();
                changed = true;
            }
            if !item.dirty {
                if let Some(def) = BUILTIN_SETTINGS.get(i) {
                    if def.widget == BuiltinControl::Choice {
                        let default_write = def
                            .enum_options
                            .first()
                            .map(|(_, value)| *value)
                            .unwrap_or("");
                        let enum_index = enum_index_for_value(default_write, def.enum_options);
                        if item.write_value.as_str() != default_write || item.enum_index != enum_index {
                            item.write_value = default_write.into();
                            item.enum_index = enum_index;
                            changed = true;
                        }
                    }
                }
            }
            if changed {
                st.device_config.builtin_items.set_row_data(i, item);
            }
        }
    }

    let st = ctx.state.borrow();
    let mut pending = Vec::new();
    for group_index in 0..st.device_config.groups.row_count() {
        let Some(group) = st.device_config.groups.row_data(group_index) else {
            continue;
        };
        if group.builtin {
            continue;
        }
        let mut items = items_vec(&group);
        let mut changed = false;
        for item in &mut items {
            if item.awaiting {
                continue;
            }
            item.awaiting = true;
            item.status = "等待读取".into();
            item.result = empty_result.clone();
            item.result_display = empty_display.clone();
            item.result_hex = empty_hex.clone();
            item.result_font_size = font;
            changed = true;
        }
        if changed {
            pending.push((
                group_index,
                group.slave_id.clone(),
                group.title.clone(),
                group.builtin,
                items,
            ));
        }
    }
    drop(st);
    for (group_index, slave_id, title, builtin, items) in pending {
        write_group_items(ctx, group_index, slave_id, title, builtin, items);
    }
    sync_active_to_ui(ui, ctx);
}

fn parse_switch_on(text: &str) -> bool {
    matches!(
        text.trim().to_lowercase().as_str(),
        "1" | "true" | "on" | "开"
    )
}

pub fn wire(ui: &MainWindow, ctx: &AppContext) {
    ui.set_config_groups(ModelRc::new(ctx.state.borrow().device_config.groups.clone()));
    ui.set_active_config_group(ctx.initial_device_config_group);
    sync_active_to_ui(ui, ctx);
    ui.set_show_add_config_form(false);
    ui.set_config_form_value_type_index(0);
    ui.set_config_form_register_count("1".into());
    ui.set_renaming_config_group_index(-1);
    ui.set_editing_config_index(-1);
    sync_layout_from_window(ui, ctx);

    let ui_weak = ui.as_weak();
    let ctx_tabs = ctx.clone();
    ui.on_config_tab_strip_width_changed(move |width| {
        if width < 80.0 {
            return;
        }
        let ui = ui_weak.unwrap();
        ctx_tabs.state.borrow_mut().device_config.tab_strip_width = width;
        sync_tab_strip_layout(&ui, &ctx_tabs);
    });

    let ui_weak = ui.as_weak();
    let ctx_add_group = ctx.clone();
    ui.on_add_device_config_group_request(move || {
        let ui = ui_weak.unwrap();
        let st = ctx_add_group.state.borrow();
        let custom_n = (0..st.device_config.groups.row_count())
            .filter_map(|i| st.device_config.groups.row_data(i))
            .filter(|g| !g.builtin)
            .count()
            + 1;
        st.device_config.groups.push(DeviceConfigGroup {
            title: format!("分组 {custom_n}").into(),
            slave_id: "0".into(),
            builtin: false,
            items: ModelRc::new(VecModel::from(Vec::<DeviceConfigItem>::new())),
        });
        let idx = st.device_config.groups.row_count() as i32 - 1;
        drop(st);
        ui.set_active_config_group(idx);
        clear_config_form(&ui);
        sync_active_to_ui(&ui, &ctx_add_group);
        sync_tab_strip_layout(&ui, &ctx_add_group);
        touch_poll_policy(&ui, &ctx_add_group);
        persist_device_config(&ctx_add_group, &ui);
    });

    let ui_weak = ui.as_weak();
    let ctx_rm = ctx.clone();
    ui.on_remove_device_config_group(move |index| {
        let ui = ui_weak.unwrap();
        let idx = index as usize;
        if is_builtin_group(&ctx_rm, idx) {
            return;
        }
        let st = ctx_rm.state.borrow();
        if idx >= st.device_config.groups.row_count() {
            return;
        }
        // 至少保留「常用」
        if st.device_config.groups.row_count() <= 1 {
            return;
        }
        st.device_config.groups.remove(idx);
        let max = st.device_config.groups.row_count().saturating_sub(1);
        drop(st);
        let new_active = (ui.get_active_config_group() as usize).min(max);
        ui.set_active_config_group(new_active as i32);
        ui.set_renaming_config_group_index(-1);
        clear_config_form(&ui);
        sync_active_to_ui(&ui, &ctx_rm);
        sync_tab_strip_layout(&ui, &ctx_rm);
        touch_poll_policy(&ui, &ctx_rm);
        persist_device_config(&ctx_rm, &ui);
    });

    let ui_weak = ui.as_weak();
    let ctx_sw = ctx.clone();
    ui.on_switch_device_config_group(move |index| {
        let ui = ui_weak.unwrap();
        ui.set_active_config_group(index);
        ui.set_renaming_config_group_index(-1);
        clear_config_form(&ui);
        sync_active_to_ui(&ui, &ctx_sw);
        touch_poll_policy(&ui, &ctx_sw);
        persist_device_config(&ctx_sw, &ui);
    });

    let ui_weak = ui.as_weak();
    let ctx_start_rename = ctx.clone();
    ui.on_start_rename_device_config_group(move |index| {
        if is_builtin_group(&ctx_start_rename, index as usize) {
            return;
        }
        let ui = ui_weak.unwrap();
        let title = ctx_start_rename
            .state
            .borrow()
            .device_config
            .groups
            .row_data(index as usize)
            .map(|g| g.title)
            .unwrap_or_default();
        ui.set_editing_group_title(title);
        ui.set_renaming_config_group_index(index);
    });

    let ui_weak = ui.as_weak();
    let ctx_rename = ctx.clone();
    ui.on_commit_rename_device_config_group(move || {
        let ui = ui_weak.unwrap();
        let idx = ui.get_renaming_config_group_index();
        if idx < 0 || is_builtin_group(&ctx_rename, idx as usize) {
            ui.set_renaming_config_group_index(-1);
            return;
        }
        let title = ui.get_editing_group_title().to_string();
        let groups = ctx_rename.state.borrow().device_config.groups.clone();
        if let Some(mut g) = groups.row_data(idx as usize) {
            if !title.trim().is_empty() {
                g.title = title.trim().into();
                groups.set_row_data(idx as usize, g);
            }
        }
        ui.set_renaming_config_group_index(-1);
        sync_tab_strip_layout(&ui, &ctx_rename);
        persist_device_config(&ctx_rename, &ui);
    });

    let ui_weak = ui.as_weak();
    let ctx_slave = ctx.clone();
    ui.on_commit_device_config_group_slave_id(move || {
        let ui = ui_weak.unwrap();
        let idx = ui.get_active_config_group() as usize;
        if is_builtin_group(&ctx_slave, idx) {
            return;
        }
        let slave = ui.get_active_group_slave_id();
        let groups = ctx_slave.state.borrow().device_config.groups.clone();
        if let Some(mut g) = groups.row_data(idx) {
            g.slave_id = slave;
            groups.set_row_data(idx, g);
        }
        touch_poll_policy(&ui, &ctx_slave);
        persist_device_config(&ctx_slave, &ui);
    });

    let ui_weak = ui.as_weak();
    let ctx_show_add = ctx.clone();
    ui.on_show_add_device_config_panel(move || {
        let ui = ui_weak.unwrap();
        if is_builtin_group(&ctx_show_add, ui.get_active_config_group() as usize) {
            return;
        }
        ui.set_editing_config_index(-1);
        ui.set_show_add_config_form(true);
        ui.set_config_form_name("".into());
        ui.set_config_form_register("".into());
        ui.set_config_form_value_type_index(0);
        ui.set_config_form_register_count("1".into());
        crate::pages::catalog_picker::reset_picker(&ui, &ctx_show_add);
    });

    let ui_weak = ui.as_weak();
    ui.on_cancel_add_device_config(move || {
        clear_config_form(&ui_weak.unwrap());
    });

    let ui_weak = ui.as_weak();
    let ctx_add = ctx.clone();
    ui.on_confirm_add_device_config(move || {
        let ui = ui_weak.unwrap();
        let group_index = ui.get_active_config_group() as usize;
        if is_builtin_group(&ctx_add, group_index) {
            return;
        }
        let name = ui.get_config_form_name().to_string();
        let register = ui.get_config_form_register().to_string();
        if name.trim().is_empty() || register.trim().is_empty() {
            return;
        }
        let count = ui
            .get_config_form_register_count()
            .to_string()
            .trim()
            .parse::<i32>()
            .unwrap_or(1)
            .max(1);
        let (result, result_display, result_hex, result_font_size) = empty_read();
        let value_type = value_type_from_index(ui.get_config_form_value_type_index());
        let item = DeviceConfigItem {
            name: name.trim().into(),
            register: register.trim().into(),
            value_type,
            register_count: count,
            widget_kind: kinds::config_widget_for_value(value_type),
            result,
            result_display,
            result_hex,
            result_font_size,
            write_value: "".into(),
            status: "等待读取".into(),
            awaiting: true,
            dirty: false,
        };

        let st = ctx_add.state.borrow();
        let Some(group) = st.device_config.groups.row_data(group_index) else {
            return;
        };
        let mut items = items_vec(&group);
        let title = group.title.clone();
        let slave_id = group.slave_id.clone();
        let builtin = group.builtin;
        drop(st);
        let edit_idx = ui.get_editing_config_index();
        if edit_idx >= 0 {
            let i = edit_idx as usize;
            if i >= items.len() {
                return;
            }
            let register_changed = items[i].register != item.register
                || items[i].value_type != item.value_type
                || items[i].register_count != item.register_count;
            items[i].name = item.name;
            items[i].register = item.register;
            items[i].value_type = item.value_type;
            items[i].register_count = item.register_count;
            items[i].widget_kind = item.widget_kind;
            if register_changed {
                items[i].result = item.result;
                items[i].result_display = item.result_display;
                items[i].result_hex = item.result_hex;
                items[i].result_font_size = item.result_font_size;
                items[i].status = item.status;
                items[i].awaiting = item.awaiting;
            }
        } else {
            items.push(item);
        }
        write_group_items(&ctx_add, group_index, slave_id, title, builtin, items);
        crate::pages::catalog_picker::remember_config_form(&ui, &ctx_add);
        clear_config_form(&ui);
        sync_active_to_ui(&ui, &ctx_add);
        touch_poll_policy(&ui, &ctx_add);
        persist_device_config(&ctx_add, &ui);
    });

    let ui_weak = ui.as_weak();
    let ctx_edit_item = ctx.clone();
    ui.on_edit_device_config_item(move |item_index| {
        let ui = ui_weak.unwrap();
        let group_index = ui.get_active_config_group() as usize;
        if is_builtin_group(&ctx_edit_item, group_index) {
            return;
        }
        let st = ctx_edit_item.state.borrow();
        let Some(group) = st.device_config.groups.row_data(group_index) else {
            return;
        };
        let Some(item) = group.items.row_data(item_index as usize) else {
            return;
        };
        drop(st);
        ui.set_editing_config_index(item_index);
        ui.set_config_form_name(item.name);
        ui.set_config_form_register(item.register);
        ui.set_config_form_value_type_index(value_type_to_index(item.value_type));
        ui.set_config_form_register_count(item.register_count.to_string().into());
        ui.set_show_add_config_form(true);
        crate::pages::catalog_picker::reset_picker(&ui, &ctx_edit_item);
    });

    let ui_weak = ui.as_weak();
    let ctx_edit = ctx.clone();
    ui.on_device_config_value_edited(move |index, value| {
        let ui = ui_weak.unwrap();
        let idx = index as usize;
        let group_index = ui.get_active_config_group() as usize;
        if is_builtin_group(&ctx_edit, group_index) {
            return;
        }
        let st = ctx_edit.state.borrow();
        let Some(group) = st.device_config.groups.row_data(group_index) else {
            return;
        };
        let mut items = items_vec(&group);
        let title = group.title.clone();
        let slave_id = group.slave_id.clone();
        let builtin = group.builtin;
        drop(st);
        let Some(item) = items.get_mut(idx) else {
            return;
        };
        item.write_value = value;
        item.dirty = true;
        item.awaiting = false;
        item.status = "未写入".into();
        write_group_items(&ctx_edit, group_index, slave_id, title, builtin, items);
        sync_active_to_ui(&ui, &ctx_edit);
    });

    let ui_weak = ui.as_weak();
    let ctx_write = ctx.clone();
    ui.on_write_device_config_item(move |index| {
        let ui = ui_weak.unwrap();
        if !ctx_write.ble.is_connected() {
            return;
        }
        let idx = index as usize;
        let group_index = ui.get_active_config_group() as usize;
        if is_builtin_group(&ctx_write, group_index) {
            return;
        }
        let st = ctx_write.state.borrow();
        let Some(group) = st.device_config.groups.row_data(group_index) else {
            return;
        };
        let mut items = items_vec(&group);
        let title = group.title.clone();
        let slave_id_text = group.slave_id.clone();
        let builtin = group.builtin;
        drop(st);
        let Some(item) = items.get_mut(idx) else {
            return;
        };

        let slave_id = slave_id_text
            .to_string()
            .trim()
            .parse::<u8>()
            .unwrap_or(0);
        let address = match parse_register_address(&item.register.to_string()) {
            Ok(a) => a,
            Err(err) => {
                item.awaiting = false;
                item.status = err.into();
                write_group_items(&ctx_write, group_index, slave_id_text, title, builtin, items);
                sync_active_to_ui(&ui, &ctx_write);
                return;
            }
        };
        let value_type = item.value_type;
        let values = match encode_write_value(
            &item.write_value.to_string(),
            value_type,
            item.register_count.max(1) as u16,
        ) {
            Ok(v) => v,
            Err(err) => {
                item.awaiting = false;
                item.status = err.into();
                write_group_items(&ctx_write, group_index, slave_id_text, title, builtin, items);
                sync_active_to_ui(&ui, &ctx_write);
                return;
            }
        };

        item.dirty = false;
        item.awaiting = false;
        item.status = "写入中…".into();
        write_group_items(
            &ctx_write,
            group_index,
            slave_id_text,
            title,
            builtin,
            items,
        );
        sync_active_to_ui(&ui, &ctx_write);
        ctx_write
            .ble
            .write_holding(slave_id, address, values, None, None);
    });

    let ui_weak = ui.as_weak();
    let ctx_rm_item = ctx.clone();
    ui.on_remove_device_config_item(move |index| {
        let ui = ui_weak.unwrap();
        let idx = index as usize;
        let group_index = ui.get_active_config_group() as usize;
        if is_builtin_group(&ctx_rm_item, group_index) {
            return;
        }
        let st = ctx_rm_item.state.borrow();
        let Some(group) = st.device_config.groups.row_data(group_index) else {
            return;
        };
        let mut items = items_vec(&group);
        let title = group.title.clone();
        let slave_id = group.slave_id.clone();
        let builtin = group.builtin;
        drop(st);
        if idx < items.len() {
            if ui.get_editing_config_index() == index {
                clear_config_form(&ui);
            }
            items.remove(idx);
            write_group_items(&ctx_rm_item, group_index, slave_id, title, builtin, items);
            sync_active_to_ui(&ui, &ctx_rm_item);
            touch_poll_policy(&ui, &ctx_rm_item);
            persist_device_config(&ctx_rm_item, &ui);
        }
    });

    let ctx_builtin_edit = ctx.clone();
    ui.on_builtin_config_value_edited(move |index, value| {
        let idx = index as usize;
        let st = ctx_builtin_edit.state.borrow();
        let Some(mut item) = st.device_config.builtin_items.row_data(idx) else {
            return;
        };
        item.write_value = value;
        item.dirty = true;
        item.awaiting = false;
        item.status = "未写入".into();
        if let Some(def) = BUILTIN_SETTINGS.get(idx) {
            refresh_builtin_enum_index(&mut item, def.enum_options);
        }
        st.device_config.builtin_items.set_row_data(idx, item);
        drop(st);
        apply_builtin_availability_in_place(&ctx_builtin_edit);
    });

    let ctx_builtin_write = ctx.clone();
    ui.on_write_builtin_config_item(move |index| {
        if !ctx_builtin_write.ble.is_connected() {
            return;
        }
        let idx = index as usize;
        let Some(def) = BUILTIN_SETTINGS.get(idx) else {
            return;
        };
        let st = ctx_builtin_write.state.borrow();
        let Some(mut item) = st.device_config.builtin_items.row_data(idx) else {
            return;
        };
        let write_text = item.write_value.to_string();
        if def.id == "device_bind" {
            let snap = ctx_builtin_write.ble.snapshot();
            if bind_option_standalone_only(&write_text)
                && is_parallel_ha1_device(&snap.device_name)
            {
                item.awaiting = false;
                item.status = "并机(HA1)设备不支持设备绑定".into();
                st.device_config.builtin_items.set_row_data(idx, item);
                return;
            }
            let Some(field) = bind_trigger_field(&write_text) else {
                item.awaiting = false;
                item.status = "未知绑定选项".into();
                st.device_config.builtin_items.set_row_data(idx, item);
                return;
            };
            item.dirty = false;
            item.awaiting = false;
            item.status = "写入中…".into();
            st.device_config.builtin_items.set_row_data(idx, item);
            drop(st);
            ctx_builtin_write.ble.write_holding(
                BUILTIN_CONFIG_SLAVE_ID,
                def.register,
                vec![field.value],
                None,
                Some(field),
            );
            return;
        }
        let values = match def.widget {
            BuiltinControl::Switch => {
                vec![if parse_switch_on(&write_text) { 1 } else { 0 }]
            }
            BuiltinControl::Choice | BuiltinControl::Number => {
                match encode_write_value(&write_text, def.value_type, def.register_count) {
                    Ok(v) => v,
                    Err(err) => {
                        item.awaiting = false;
                        item.status = err.into();
                        st.device_config.builtin_items.set_row_data(idx, item);
                        return;
                    }
                }
            }
        };
        item.dirty = false;
        item.awaiting = false;
        item.status = "写入中…".into();
        st.device_config.builtin_items.set_row_data(idx, item);
        drop(st);

        ctx_builtin_write.ble.write_holding(
            BUILTIN_CONFIG_SLAVE_ID,
            def.register,
            values,
            def.bit,
            def.field,
        );
    });

    wifi_provision::wire_wifi(ui, ctx);
}
