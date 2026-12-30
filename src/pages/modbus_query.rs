//! Modbus 查询页：标签、查询卡片、拖拽布局与轮询结果合并。
//!
//! # 数据流
//!
//! 1. 用户编辑列表 → 内存 [`ModbusQueryState`] + [`crate::services::modbus_query_store::save`]  
//! 2. [`crate::services::poll_sync::sync_poll_policy`] → worker 按当前标签轮询  
//! 3. 结果写入 `QueryPollSnapshot` → [`apply_query_poll_results`] 合并到卡片  
//!    （只更新 `status`/`result`，不改寄存器定义）
//!
//! 查询项「倍数」：显示值 ≈ 原始整数 / scale（设备配置页无倍数）。

use std::rc::Rc;

use log::{debug, warn};
use slint::language::{DragAction, DropEvent};
use slint::{ComponentHandle, DataTransfer, Model, ModelRc, SharedString, VecModel};

use crate::app::{close_dialog, open_dialog};
use crate::services::ble::modbus::{
    integer_debug_hex, parse_register_count, parse_scale, value_type_from_index,
    value_type_to_index,
};
use crate::services::modbus::QueryPollStatus;
use crate::services::modbus_query_store;
use crate::services::poll_sync::sync_poll_policy;
use crate::state::query::{QUERY_PENDING_TEXT, tabs_to_schema};
use crate::state::{AppContext, AppPage};
use crate::ui::{
    DialogKind, MainWindow, ModbusDndApi, ModbusQueryItem, ModbusQueryLayoutRow, ModbusTab,
    QueryCardStatus, RegValueType,
};

const CARD_WIDTH: f32 = 180.0;
const CARD_HEIGHT: f32 = 124.0;
const CARD_SPACING: f32 = 12.0;
/// 窗口客户区 → 查询网格：侧栏 160 + 内容区左右 8+8 + 面板左右 8+8。
const GRID_WINDOW_CHROME: f32 = 192.0;
/// 窗口客户区 → 标签条：侧栏 160 + 内容区左右 8+8（标签在面板外）。
const TAB_WINDOW_CHROME: f32 = 176.0;

#[derive(Clone)]
struct QueryDragPayload {
    tab_index: usize,
    source_index: usize,
}

fn default_tab(title: &str, with_sample: bool) -> ModbusTab {
    let items = if with_sample {
        vec![enrich_query_item(ModbusQueryItem {
            name: "室内温度".into(),
            register: "40001".into(),
            value_type: RegValueType::Integer,
            register_count: 1,
            scale: 1,
            status: QueryCardStatus::Ok,
            result: "24.6 °C".into(),
            result_display: SharedString::default(),
            result_hex: SharedString::default(),
            result_hex_below: false,
            result_font_size: 20,
        })]
    } else {
        vec![]
    };
    ModbusTab {
        title: title.into(),
        slave_id: "0".into(),
        items: ModelRc::new(VecModel::from(items)),
    }
}

fn clear_query_form(ui: &MainWindow) {
    ui.set_show_add_query_form(false);
    ui.set_editing_query_index(-1);
    ui.set_query_form_name(SharedString::default());
    ui.set_query_form_register(SharedString::default());
    ui.set_query_form_value_type_index(0);
    ui.set_query_form_register_count(SharedString::default());
    ui.set_query_form_scale(SharedString::default());
}

fn new_pending_query_item(
    name: &str,
    register: &str,
    value_type_index: i32,
    register_count_text: &str,
    scale_text: &str,
) -> ModbusQueryItem {
    enrich_query_item(ModbusQueryItem {
        name: name.into(),
        register: register.into(),
        value_type: value_type_from_index(value_type_index),
        register_count: parse_register_count(register_count_text, 1) as i32,
        scale: parse_scale(scale_text) as i32,
        status: QueryCardStatus::Pending,
        result: QUERY_PENDING_TEXT.into(),
        result_display: SharedString::default(),
        result_hex: SharedString::default(),
        result_hex_below: false,
        result_font_size: 20,
    })
}

fn clear_selection(ctx: &AppContext, ui: &MainWindow) {
    ctx.state.borrow_mut().modbus_query.selected_indices.clear();
    sync_selection_ui(ctx, ui);
}

fn sync_selection_ui(ctx: &AppContext, ui: &MainWindow) {
    let st = ctx.state.borrow();
    let tab_index = ui.get_active_modbus_tab() as usize;
    let count = st
        .modbus_query
        .tabs
        .row_data(tab_index)
        .map(|tab| tab.items.row_count())
        .unwrap_or(0);
    let states: Vec<bool> = (0..count)
        .map(|i| st.modbus_query.selected_indices.contains(&i))
        .collect();
    let has_selected = !st.modbus_query.selected_indices.is_empty();
    drop(st);
    ui.set_query_selection_states(ModelRc::new(VecModel::from(states)));
    ui.set_has_selected_queries(has_selected);
}

fn adjust_selection_after_remove(ctx: &AppContext, ui: &MainWindow, removed_index: usize) {
    let mut st = ctx.state.borrow_mut();
    st.modbus_query.selected_indices = st
        .modbus_query
        .selected_indices
        .iter()
        .filter_map(|&idx| {
            if idx == removed_index {
                None
            } else if idx > removed_index {
                Some(idx - 1)
            } else {
                Some(idx)
            }
        })
        .collect();
    drop(st);
    sync_selection_ui(ctx, ui);
}

fn cancel_rename(ui: &MainWindow) {
    ui.set_renaming_tab_index(-1);
    ui.set_editing_tab_title(SharedString::default());
}

fn result_font_size(char_count: usize) -> i32 {
    match char_count {
        0..=6 => 20,
        7..=12 => 16,
        13..=20 => 13,
        _ => 11,
    }
}

/// 卡片内容区约 148px；估算十进制与 hex 胶囊能否同一行完整显示。
fn hex_should_stack(display: &str, hex: &str, font_px: i32) -> bool {
    if hex.is_empty() {
        return false;
    }
    const INNER_PX: i32 = 148;
    const HEX_FONT_PX: i32 = 11;
    const CHIP_PAD_PX: i32 = 12;
    const GAP_PX: i32 = 8;
    let approx_w = |n: usize, px: i32| n as i32 * px * 62 / 100;
    let row = approx_w(display.chars().count(), font_px)
        + approx_w(hex.chars().count(), HEX_FONT_PX)
        + CHIP_PAD_PX
        + GAP_PX;
    row > INNER_PX
}

fn enrich_query_item(mut item: ModbusQueryItem) -> ModbusQueryItem {
    apply_query_result_fields(&mut item);
    item
}

struct FoldedPoll {
    status: QueryCardStatus,
    /// 为假时保留卡片上一次的读数，只改状态点。
    replace_result: bool,
}

/// 丢包不覆盖已有读数。连续失败：一轮黄，再失败红。
/// 还没有成功读数时维持等待。地址无效和解析失败仍改写读数。
fn fold_query_poll(prev_status: QueryCardStatus, incoming_status: QueryPollStatus) -> FoldedPoll {
    match incoming_status {
        QueryPollStatus::Ok => FoldedPoll {
            status: QueryCardStatus::Ok,
            replace_result: true,
        },
        QueryPollStatus::Failed => {
            let status = match prev_status {
                QueryCardStatus::Ok => QueryCardStatus::Missed,
                QueryCardStatus::Missed | QueryCardStatus::Stalled => QueryCardStatus::Stalled,
                _ => QueryCardStatus::Pending,
            };
            FoldedPoll {
                status,
                replace_result: false,
            }
        }
        QueryPollStatus::BadAddress => FoldedPoll {
            status: QueryCardStatus::BadAddress,
            replace_result: true,
        },
        QueryPollStatus::ParseError => FoldedPoll {
            status: QueryCardStatus::ParseError,
            replace_result: true,
        },
    }
}

fn apply_query_result_fields(item: &mut ModbusQueryItem) {
    let display = item.result.to_string();
    let hex = integer_debug_hex(
        &display,
        item.value_type,
        if item.scale > 0 { item.scale as u32 } else { 1 },
    );
    let font = result_font_size(display.chars().count());
    item.result_font_size = font;
    item.result_hex_below = hex_should_stack(&display, &hex, font);
    item.result_hex = hex.into();
    item.result_display = display.into();
}

fn enrich_query_items(items: Vec<ModbusQueryItem>) -> Vec<ModbusQueryItem> {
    items.into_iter().map(enrich_query_item).collect()
}

/// 将当前激活标签的查询项推到 Slint（卡片直接绑定此属性，避免嵌套 model 不刷新）。
pub fn sync_active_query_items_to_ui(ui: &MainWindow, ctx: &AppContext) {
    let tabs = ctx.state.borrow().modbus_query.tabs.clone();
    sync_active_query_items_from_tabs(ui, &tabs);
}

fn sync_active_query_items_from_tabs(ui: &MainWindow, tabs: &Rc<VecModel<ModbusTab>>) {
    let active = ui.get_active_modbus_tab() as usize;
    let items = tabs
        .row_data(active)
        .map(|tab| {
            (0..tab.items.row_count())
                .filter_map(|i| tab.items.row_data(i))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let summary: Vec<String> = items
        .iter()
        .enumerate()
        .map(|(i, it)| format!("#{i} {}={}", it.register, it.result))
        .collect();
    debug!(
        target: "ble_gui::query_ui",
        "sync_active_query_items 标签={active} 共 {} 项 → UI: [{}]",
        items.len(),
        summary.join(", "),
    );
    ui.set_active_query_items(ModelRc::new(VecModel::from(items.clone())));
    let ui_count = ui.get_active_query_items().row_count();
    if ui_count != items.len() {
        warn!(
            target: "ble_gui::query_ui",
            "active-query-items 写入后 row_count 不一致: 期望 {} 实际 {ui_count}",
            items.len(),
        );
    }
}

/// 按当前窗口宽度重算卡片列数与标签换行（刚进页时 `changed width` 不会触发）。
pub fn sync_layout_from_window(ui: &MainWindow, ctx: &AppContext) {
    let window = ui.window();
    let scale = window.scale_factor().max(0.01);
    let win_w = window.size().width as f32 / scale;
    if win_w < CARD_WIDTH + GRID_WINDOW_CHROME {
        return;
    }
    {
        let mut st = ctx.state.borrow_mut();
        st.modbus_query.grid_layout.width = (win_w - GRID_WINDOW_CHROME).max(CARD_WIDTH);
        st.modbus_query.grid_layout.tab_strip_width = (win_w - TAB_WINDOW_CHROME).max(80.0);
    }
    sync_query_layout(ui, ctx);
    sync_tab_strip_layout(ui, ctx);
}

/// 将 worker 轮询结果合并到当前激活标签的查询卡片（仅在有新数据时更新 UI）。
pub fn apply_query_poll_results(ui: &MainWindow, ctx: &AppContext) {
    let ui_page = ctx.ble.ui_page();
    let slint_page = ui.get_current_page();
    if ui_page != slint_page {
        warn!(
            target: "ble_gui::query_ui",
            "页面状态不一致: ble.ui_page={ui_page:?} slint.current_page={slint_page:?}",
        );
    }

    let tabs = ctx.state.borrow().modbus_query.tabs.clone();
    let snapshot = ctx
        .modbus
        .shared_query_live()
        .lock()
        .map(|s| s.clone())
        .unwrap_or_default();

    let active = ui.get_active_modbus_tab() as usize;

    if snapshot.items.is_empty() {
        if !ctx.ble.is_connected() {
            reset_all_query_runtime(ui, ctx);
        }
        return;
    }

    let crate::services::modbus::QueryPollTarget::ModbusQuery { tab_index } = snapshot.target
    else {
        return;
    };

    if tab_index != active {
        debug!(
            target: "ble_gui::query_ui",
            "apply 跳过: 快照标签 {tab_index} != 当前标签 {active}",
        );
        return;
    }

    let Some(tab) = tabs.row_data(active) else {
        return;
    };

    let items_model = tab.items.clone();
    let mut items_vec: Vec<ModbusQueryItem> = (0..items_model.row_count())
        .filter_map(|i| items_model.row_data(i))
        .collect();

    let mut changed = false;
    for r in &snapshot.items {
        let Some(item) = items_vec.get_mut(r.item_index) else {
            warn!(
                target: "ble_gui::query_ui",
                "apply 跳过快照项 [#{}]: item_index 超出卡片范围 (len={})",
                r.item_index,
                items_vec.len(),
            );
            continue;
        };
        let folded = fold_query_poll(item.status, r.status);
        let next_status = folded.status;
        let new_result: SharedString = r.result.clone().into();
        let next_result: SharedString = if folded.replace_result {
            new_result
        } else {
            item.result.clone()
        };
        if item.status != next_status || item.result != next_result {
            let result_changed = item.result != next_result;
            item.status = next_status;
            item.result = next_result;
            if result_changed {
                apply_query_result_fields(item);
            }
            changed = true;
        }
    }

    if !changed {
        return;
    }

    // 只改卡片上的结果，不整行替换标签，避免盖掉正在编辑的从站号和标题。
    for (index, item) in items_vec.into_iter().enumerate() {
        items_model.set_row_data(index, item);
    }
    sync_active_query_items_from_tabs(ui, &tabs);
}

fn touch_poll_policy(ui: &MainWindow, ctx: &AppContext) {
    if ctx.ble.ui_page() == AppPage::Modbus {
        sync_poll_policy(ui, ctx);
    }
}

fn persist_modbus_query(ctx: &AppContext, ui: &MainWindow) {
    let tabs = ctx.state.borrow().modbus_query.tabs.clone();
    let active_tab = ui.get_active_modbus_tab();
    if let Err(e) = modbus_query_store::save(&tabs_to_schema(&tabs), active_tab) {
        warn!(
            target: "ble_gui::query_store",
            "保存 Modbus 查询配置失败: {e}",
        );
    }
}

/// 断开后每个标签上的读数都回到「等待查询」。名称和寄存器仍留在本机配置里。
fn reset_all_query_runtime(ui: &MainWindow, ctx: &AppContext) {
    let tabs = ctx.state.borrow().modbus_query.tabs.clone();
    let mut any_changed = false;
    for tab_index in 0..tabs.row_count() {
        let Some(tab) = tabs.row_data(tab_index) else {
            continue;
        };
        let items_model = tab.items.clone();
        let mut items_vec: Vec<ModbusQueryItem> = (0..items_model.row_count())
            .filter_map(|i| items_model.row_data(i))
            .collect();
        let mut changed = false;
        for item in &mut items_vec {
            if item.status != QueryCardStatus::Pending || item.result.as_str() != QUERY_PENDING_TEXT
            {
                crate::state::query::reset_item_runtime(item);
                changed = true;
            }
        }
        if !changed {
            continue;
        }
        any_changed = true;
        for (index, item) in items_vec.into_iter().enumerate() {
            items_model.set_row_data(index, item);
        }
    }
    if any_changed {
        sync_active_query_items_from_tabs(ui, &tabs);
    }
}

fn clone_query_item_for_copy(source: &ModbusQueryItem) -> ModbusQueryItem {
    enrich_query_item(ModbusQueryItem {
        name: source.name.clone(),
        register: source.register.clone(),
        value_type: source.value_type.clone(),
        register_count: source.register_count,
        scale: source.scale,
        status: QueryCardStatus::Pending,
        result: QUERY_PENDING_TEXT.into(),
        result_display: SharedString::default(),
        result_hex: SharedString::default(),
        result_hex_below: false,
        result_font_size: 20,
    })
}

fn sync_active_tab_slave_id(ui: &MainWindow, ctx: &AppContext) {
    let st = ctx.state.borrow();
    let tab_index = ui.get_active_modbus_tab() as usize;
    if let Some(tab) = st.modbus_query.tabs.row_data(tab_index) {
        ui.set_active_tab_slave_id(tab.slave_id.clone());
    }
}

fn cards_per_row(width: f32) -> usize {
    let stride = CARD_WIDTH + CARD_SPACING;
    ((width + CARD_SPACING) / stride).floor().max(1.0) as usize
}

fn compute_layout_rows(count: usize, width: f32) -> Vec<ModbusQueryLayoutRow> {
    let cols = cards_per_row(width);
    (0..count)
        .collect::<Vec<_>>()
        .chunks(cols)
        .map(|chunk| ModbusQueryLayoutRow {
            indices: ModelRc::new(VecModel::from(
                chunk.iter().map(|&idx| idx as i32).collect::<Vec<_>>(),
            )),
        })
        .collect()
}

fn drop_index_from_position(x: f32, y: f32, width: f32, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    let cols = cards_per_row(width);
    let stride_x = CARD_WIDTH + CARD_SPACING;
    let stride_y = CARD_HEIGHT + CARD_SPACING;
    let row = (y / stride_y).floor().max(0.0) as usize;
    let col = (x / stride_x).floor().max(0.0) as usize;
    let cell_x = x - col as f32 * stride_x;
    let insert_after = cell_x > CARD_WIDTH / 2.0;
    let index = row * cols + col + if insert_after { 1 } else { 0 };
    index.min(count)
}

fn tab_item_width(title: &str) -> f32 {
    (title.chars().count() as f32 * 7.5 + 24.0).max(72.0)
}

fn compute_tab_rows(tabs: &Rc<VecModel<ModbusTab>>, width: f32) -> Vec<ModbusQueryLayoutRow> {
    let width = width.max(80.0);
    let mut rows: Vec<Vec<i32>> = Vec::new();
    let mut current: Vec<i32> = Vec::new();
    let mut used = 0.0;
    for i in 0..tabs.row_count() {
        let title = tabs
            .row_data(i)
            .map(|t| t.title.to_string())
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
    let width = st.modbus_query.grid_layout.tab_strip_width;
    let rows = compute_tab_rows(&st.modbus_query.tabs, width);
    drop(st);
    ui.set_modbus_tab_layout_rows(ModelRc::new(VecModel::from(rows)));
}

fn sync_query_layout(ui: &MainWindow, ctx: &AppContext) {
    let (count, width) = {
        let st = ctx.state.borrow();
        let tab_index = ui.get_active_modbus_tab() as usize;
        let count = st
            .modbus_query
            .tabs
            .row_data(tab_index)
            .map(|tab| tab.items.row_count())
            .unwrap_or(0);
        (count, st.modbus_query.grid_layout.width)
    };
    let rows = compute_layout_rows(count, width);
    ui.set_modbus_query_layout_rows(ModelRc::new(VecModel::from(rows)));
}

fn set_query_hint(ui: &MainWindow, hint: &str) {
    ui.set_query_edit_hint(hint.into());
}

fn parse_slave_id(text: &str) -> Result<u8, ()> {
    let value: u16 = text.trim().parse().map_err(|_| ())?;
    if value > 247 {
        return Err(());
    }
    Ok(value as u8)
}

fn update_tab_items(
    ctx: &AppContext,
    ui: &MainWindow,
    tab_index: usize,
    items: Vec<ModbusQueryItem>,
) {
    let items = enrich_query_items(items);
    let st = ctx.state.borrow();
    if tab_index >= st.modbus_query.tabs.row_count() {
        return;
    }
    let tab = st.modbus_query.tabs.row_data(tab_index).unwrap();
    let tabs = st.modbus_query.tabs.clone();
    drop(st);
    tabs.set_row_data(
        tab_index,
        ModbusTab {
            title: tab.title,
            slave_id: tab.slave_id,
            items: ModelRc::new(VecModel::from(items)),
        },
    );
    sync_query_layout(ui, ctx);
    sync_selection_ui(ctx, ui);
    sync_active_query_items_from_tabs(ui, &tabs);
    touch_poll_policy(ui, ctx);
    persist_modbus_query(ctx, ui);
}

fn reorder_modbus_query(
    ctx: &AppContext,
    ui: &MainWindow,
    tab_index: usize,
    from: usize,
    mut to: usize,
) {
    let st = ctx.state.borrow();
    if tab_index >= st.modbus_query.tabs.row_count() {
        return;
    }
    let tab = st.modbus_query.tabs.row_data(tab_index).unwrap();
    let items = tab.items.clone();
    let count = items.row_count();
    if from >= count || to > count {
        return;
    }
    if from == to || from + 1 == to {
        return;
    }

    let to_orig = to;
    let mut items_vec: Vec<ModbusQueryItem> =
        (0..count).filter_map(|i| items.row_data(i)).collect();
    let item = items_vec.remove(from);
    if to > from {
        to -= 1;
    }
    to = to.min(items_vec.len());
    items_vec.insert(to, item);

    drop(st);
    {
        let mut st = ctx.state.borrow_mut();
        st.modbus_query.selected_indices = st
            .modbus_query
            .selected_indices
            .iter()
            .map(|&i| remap_index_after_reorder(i, from, to_orig))
            .collect();
    }
    update_tab_items(ctx, ui, tab_index, items_vec);
}

/// `to` 为插入前下标（与 [`drop_index_from_position`] 相同）。
fn remap_index_after_reorder(i: usize, from: usize, to: usize) -> usize {
    if from == to || from + 1 == to {
        return i;
    }
    let dest = if to > from { to - 1 } else { to };
    if i == from {
        return dest;
    }
    let mut j = i;
    if i > from {
        j -= 1;
    }
    if j >= dest {
        j += 1;
    }
    j
}

fn open_copy_dialog(ui: &MainWindow, ctx: &AppContext, src_tab: usize, src_items: &[usize]) {
    if src_items.is_empty() {
        return;
    }
    let mut st = ctx.state.borrow_mut();
    let count = st.modbus_query.tabs.row_count();
    let mut labels = Vec::new();
    let mut targets = Vec::new();
    for i in 0..count {
        if i == src_tab {
            continue;
        }
        let tab = st.modbus_query.tabs.row_data(i).unwrap();
        labels.push(SharedString::from(format!(
            "{} · 从站 {}",
            tab.title, tab.slave_id
        )));
        targets.push(i);
    }
    if targets.is_empty() {
        return;
    }
    st.modbus_query.copy_target_tabs = targets;
    st.modbus_query.pending_copy_src_tab = src_tab as i32;
    st.modbus_query.pending_copy_src_items = src_items.to_vec();
    drop(st);
    ui.set_dialog_tab_options(ModelRc::new(VecModel::from(labels)));
    open_dialog(ui, DialogKind::CopyQuery);
}

fn copy_queries_to_tab(ctx: &AppContext, ui: &MainWindow, target_tab: usize) {
    let st = ctx.state.borrow();
    let src_tab = st.modbus_query.pending_copy_src_tab as usize;
    let src_items = st.modbus_query.pending_copy_src_items.clone();
    if src_tab >= st.modbus_query.tabs.row_count() || target_tab >= st.modbus_query.tabs.row_count()
    {
        return;
    }
    let source_tab = st.modbus_query.tabs.row_data(src_tab).unwrap();
    let source_items = source_tab.items.clone();
    let target = st.modbus_query.tabs.row_data(target_tab).unwrap();
    let target_items = target.items.clone();
    let mut items_vec: Vec<ModbusQueryItem> = (0..target_items.row_count())
        .filter_map(|i| target_items.row_data(i))
        .collect();
    for src_item in src_items {
        if src_item >= source_items.row_count() {
            continue;
        }
        let Some(source_item) = source_items.row_data(src_item) else {
            continue;
        };
        items_vec.push(clone_query_item_for_copy(&source_item));
    }
    let title = target.title;
    let slave_id = target.slave_id;
    let tabs = st.modbus_query.tabs.clone();
    drop(st);
    tabs.set_row_data(
        target_tab,
        ModbusTab {
            title,
            slave_id,
            items: ModelRc::new(VecModel::from(items_vec)),
        },
    );
    close_dialog(ui);
    clear_selection(ctx, ui);
    sync_query_layout(ui, ctx);
    sync_active_query_items_to_ui(ui, ctx);
    persist_modbus_query(ctx, ui);
}

pub fn wire(ui: &MainWindow, ctx: &AppContext) {
    let dnd = ui.global::<ModbusDndApi>();

    let ui_weak = ui.as_weak();
    dnd.on_make_data(move |source_index| {
        let ui = ui_weak.unwrap();
        let mut transfer = DataTransfer::default();
        transfer.set_user_data(Rc::new(QueryDragPayload {
            tab_index: ui.get_active_modbus_tab() as usize,
            source_index: source_index as usize,
        }));
        transfer
    });

    dnd.on_can_drop(|event: DropEvent| -> DragAction {
        if event
            .data
            .user_data()
            .and_then(|rc| rc.downcast::<QueryDragPayload>().ok())
            .is_some()
        {
            return DragAction::Move;
        }
        DragAction::None
    });

    dnd.on_drop_index(|hover_x, hover_y, grid_width, count| {
        drop_index_from_position(hover_x, hover_y, grid_width, count.max(0) as usize) as i32
    });

    let ui_weak = ui.as_weak();
    let ctx_reorder = ctx.clone();
    dnd.on_dropped(move |event: DropEvent, hover_x, hover_y, grid_width| {
        let ui = ui_weak.unwrap();
        let Some(payload) = event
            .data
            .user_data()
            .and_then(|rc| rc.downcast::<QueryDragPayload>().ok())
        else {
            return;
        };
        let st = ctx_reorder.state.borrow();
        let count = st
            .modbus_query
            .tabs
            .row_data(payload.tab_index)
            .map(|tab| tab.items.row_count())
            .unwrap_or(0);
        drop(st);

        let target_index = drop_index_from_position(hover_x, hover_y, grid_width, count);
        reorder_modbus_query(
            &ctx_reorder,
            &ui,
            payload.tab_index,
            payload.source_index,
            target_index,
        );
    });

    let ui_weak = ui.as_weak();
    let ctx_layout = ctx.clone();
    ui.on_modbus_query_layout_width_changed(move |width| {
        if width < CARD_WIDTH {
            return;
        }
        let ui = ui_weak.unwrap();
        ctx_layout.state.borrow_mut().modbus_query.grid_layout.width = width;
        sync_query_layout(&ui, &ctx_layout);
    });

    let ui_weak = ui.as_weak();
    let ctx_tabs = ctx.clone();
    ui.on_modbus_tab_strip_width_changed(move |width| {
        if width < 80.0 {
            return;
        }
        let ui = ui_weak.unwrap();
        ctx_tabs
            .state
            .borrow_mut()
            .modbus_query
            .grid_layout
            .tab_strip_width = width;
        sync_tab_strip_layout(&ui, &ctx_tabs);
    });

    sync_layout_from_window(ui, ctx);
    sync_active_tab_slave_id(ui, ctx);
    sync_selection_ui(ctx, ui);
    sync_active_query_items_to_ui(ui, ctx);
    touch_poll_policy(ui, ctx);

    ui.on_add_modbus_tab_request({
        let ui_weak = ui.as_weak();
        move || {
            let ui = ui_weak.unwrap();
            set_query_hint(&ui, "");
            open_dialog(&ui, DialogKind::NewTab);
        }
    });

    let ui_weak = ui.as_weak();
    let ctx_rm = ctx.clone();
    ui.on_remove_modbus_tab(move |index| {
        let ui = ui_weak.unwrap();
        cancel_rename(&ui);
        clear_query_form(&ui);
        clear_selection(&ctx_rm, &ui);
        let st = ctx_rm.state.borrow_mut();
        if st.modbus_query.tabs.row_count() <= 1 {
            return;
        }
        let idx = index as usize;
        if idx < st.modbus_query.tabs.row_count() {
            st.modbus_query.tabs.remove(idx);
        }
        let active = ui.get_active_modbus_tab() as usize;
        let new_active = if active >= st.modbus_query.tabs.row_count() {
            st.modbus_query.tabs.row_count().saturating_sub(1)
        } else {
            active
        };
        drop(st);
        ui.set_active_modbus_tab(new_active as i32);
        sync_query_layout(&ui, &ctx_rm);
        sync_tab_strip_layout(&ui, &ctx_rm);
        sync_active_tab_slave_id(&ui, &ctx_rm);
        sync_active_query_items_to_ui(&ui, &ctx_rm);
        sync_selection_ui(&ctx_rm, &ui);
        touch_poll_policy(&ui, &ctx_rm);
        persist_modbus_query(&ctx_rm, &ui);
    });

    let ui_weak = ui.as_weak();
    let ctx_switch = ctx.clone();
    ui.on_switch_modbus_tab(move |index| {
        let ui = ui_weak.unwrap();
        cancel_rename(&ui);
        clear_query_form(&ui);
        clear_selection(&ctx_switch, &ui);
        ui.set_active_modbus_tab(index);
        sync_query_layout(&ui, &ctx_switch);
        sync_active_tab_slave_id(&ui, &ctx_switch);
        sync_active_query_items_to_ui(&ui, &ctx_switch);
        touch_poll_policy(&ui, &ctx_switch);
        persist_modbus_query(&ctx_switch, &ui);
    });

    let ui_weak = ui.as_weak();
    let ctx_rename = ctx.clone();
    ui.on_start_rename_modbus_tab(move |index| {
        let ui = ui_weak.unwrap();
        clear_query_form(&ui);
        clear_selection(&ctx_rename, &ui);
        let title = {
            let st = ctx_rename.state.borrow();
            st.modbus_query
                .tabs
                .row_data(index as usize)
                .map(|tab| tab.title)
        };
        if let Some(title) = title {
            ui.set_editing_tab_title(title);
            ui.set_renaming_tab_index(index);
            ui.set_active_modbus_tab(index);
        }
    });

    let ui_weak = ui.as_weak();
    let ctx_commit = ctx.clone();
    ui.on_commit_rename_modbus_tab(move || {
        let ui = ui_weak.unwrap();
        let name = ui.get_editing_tab_title().trim().to_string();
        if name.is_empty() {
            set_query_hint(&ui, "标签名称不能为空");
            return;
        }
        let idx = ui.get_renaming_tab_index() as usize;
        let tabs = ctx_commit.state.borrow().modbus_query.tabs.clone();
        let Some(tab) = tabs.row_data(idx) else {
            set_query_hint(&ui, "当前标签不存在，无法改名");
            return;
        };
        let items = tab.items.clone();
        let slave_id = tab.slave_id;
        tabs.set_row_data(
            idx,
            ModbusTab {
                title: name.into(),
                slave_id,
                items,
            },
        );
        cancel_rename(&ui);
        set_query_hint(&ui, "");
        persist_modbus_query(&ctx_commit, &ui);
        sync_tab_strip_layout(&ui, &ctx_commit);
    });

    let ui_weak = ui.as_weak();
    ui.on_cancel_rename_modbus_tab(move || {
        cancel_rename(&ui_weak.unwrap());
    });

    let ui_weak = ui.as_weak();
    let ctx_slave = ctx.clone();
    ui.on_commit_tab_slave_id(move || {
        let ui = ui_weak.unwrap();
        let text = ui.get_active_tab_slave_id().trim().to_string();
        let Ok(slave_id) = parse_slave_id(&text) else {
            set_query_hint(&ui, "从站号须为 0～247 的整数");
            return;
        };
        let idx = ui.get_active_modbus_tab() as usize;
        let tabs = ctx_slave.state.borrow().modbus_query.tabs.clone();
        let Some(tab) = tabs.row_data(idx) else {
            set_query_hint(&ui, "当前标签不存在，无法保存从站号");
            return;
        };
        let items = tab.items.clone();
        let title = tab.title;
        tabs.set_row_data(
            idx,
            ModbusTab {
                title,
                slave_id: slave_id.to_string().into(),
                items,
            },
        );
        ui.set_active_tab_slave_id(slave_id.to_string().into());
        set_query_hint(&ui, "");
        touch_poll_policy(&ui, &ctx_slave);
        persist_modbus_query(&ctx_slave, &ui);
    });

    let ui_weak = ui.as_weak();
    let ctx_panel = ctx.clone();
    ui.on_show_add_query_panel(move |tab_index| {
        let ui = ui_weak.unwrap();
        cancel_rename(&ui);
        clear_selection(&ctx_panel, &ui);
        ctx_panel.state.borrow_mut().modbus_query.pending_query_tab = tab_index;
        set_query_hint(&ui, "");
        ui.set_editing_query_index(-1);
        ui.set_query_form_name(SharedString::default());
        ui.set_query_form_register(SharedString::default());
        ui.set_query_form_value_type_index(0);
        ui.set_show_add_query_form(true);
        crate::pages::catalog_picker::reset_picker(&ui, &ctx_panel);
    });

    let ui_weak = ui.as_weak();
    ui.on_cancel_add_query(move || {
        clear_query_form(&ui_weak.unwrap());
    });

    let ui_weak = ui.as_weak();
    let ctx_add = ctx.clone();
    ui.on_confirm_add_query(move || {
        let ui = ui_weak.unwrap();
        let name = ui.get_query_form_name().trim().to_string();
        let register = ui.get_query_form_register().trim().to_string();
        if name.is_empty() || register.is_empty() {
            set_query_hint(&ui, "请填写名称和寄存器后再添加");
            return;
        }
        let value_type_index = ui.get_query_form_value_type_index();
        let register_count = ui.get_query_form_register_count().to_string();
        let scale = ui.get_query_form_scale().to_string();
        let tab_idx = ctx_add.state.borrow().modbus_query.pending_query_tab as usize;
        let edit_idx = ui.get_editing_query_index();
        let st = ctx_add.state.borrow();
        if tab_idx >= st.modbus_query.tabs.row_count() {
            set_query_hint(&ui, "当前标签已变化，请重新点「添加查询」");
            return;
        }
        let tab = st.modbus_query.tabs.row_data(tab_idx).unwrap();
        let items = tab.items.clone();
        let mut items_vec: Vec<ModbusQueryItem> = (0..items.row_count())
            .filter_map(|i| items.row_data(i))
            .collect();
        let item =
            new_pending_query_item(&name, &register, value_type_index, &register_count, &scale);
        if edit_idx >= 0 {
            let i = edit_idx as usize;
            if i >= items_vec.len() {
                drop(st);
                set_query_hint(&ui, "要编辑的查询项已不存在，请重新打开");
                return;
            }
            items_vec[i] = item;
        } else {
            items_vec.push(item);
        }
        drop(st);
        crate::pages::catalog_picker::remember_query_form(&ui, &ctx_add);
        clear_query_form(&ui);
        set_query_hint(&ui, "");
        update_tab_items(&ctx_add, &ui, tab_idx, items_vec);
    });

    let ui_weak = ui.as_weak();
    let ctx_rm_query = ctx.clone();
    ui.on_remove_modbus_query(move |tab_index, item_index| {
        let ui = ui_weak.unwrap();
        let t_idx = tab_index as usize;
        let i_idx = item_index as usize;
        let st = ctx_rm_query.state.borrow();
        if t_idx >= st.modbus_query.tabs.row_count() {
            return;
        }
        let tab = st.modbus_query.tabs.row_data(t_idx).unwrap();
        let items = tab.items.clone();
        if i_idx >= items.row_count() {
            return;
        }
        let mut items_vec: Vec<ModbusQueryItem> = (0..items.row_count())
            .filter_map(|i| items.row_data(i))
            .collect();
        items_vec.remove(i_idx);
        drop(st);
        adjust_selection_after_remove(&ctx_rm_query, &ui, i_idx);
        update_tab_items(&ctx_rm_query, &ui, t_idx, items_vec);
    });

    let ui_weak = ui.as_weak();
    let ctx_edit = ctx.clone();
    ui.on_edit_modbus_query(move |item_index| {
        let ui = ui_weak.unwrap();
        cancel_rename(&ui);
        let tab_index = ui.get_active_modbus_tab();
        let st = ctx_edit.state.borrow();
        let Some(tab) = st.modbus_query.tabs.row_data(tab_index as usize) else {
            return;
        };
        let Some(item) = tab.items.row_data(item_index as usize) else {
            return;
        };
        drop(st);
        ctx_edit.state.borrow_mut().modbus_query.pending_query_tab = tab_index;
        ui.set_editing_query_index(item_index);
        ui.set_query_form_name(item.name);
        ui.set_query_form_register(item.register);
        ui.set_query_form_value_type_index(value_type_to_index(item.value_type));
        ui.set_query_form_register_count(item.register_count.to_string().into());
        ui.set_query_form_scale(item.scale.to_string().into());
        ui.set_show_add_query_form(true);
        crate::pages::catalog_picker::reset_picker(&ui, &ctx_edit);
    });

    let ui_weak = ui.as_weak();
    let ctx_sel = ctx.clone();
    ui.on_select_modbus_query(move |index, ctrl| {
        let ui = ui_weak.unwrap();
        let idx = index as usize;
        let mut st = ctx_sel.state.borrow_mut();
        let selected = &mut st.modbus_query.selected_indices;
        if ctrl {
            if let Some(pos) = selected.iter().position(|&i| i == idx) {
                selected.remove(pos);
            } else {
                selected.push(idx);
            }
        } else if selected.len() == 1 && selected[0] == idx {
            selected.clear();
        } else {
            *selected = vec![idx];
        }
        drop(st);
        sync_selection_ui(&ctx_sel, &ui);
    });

    let ui_weak = ui.as_weak();
    let ctx_copy_sel = ctx.clone();
    ui.on_copy_selected_modbus_query(move || {
        let ui = ui_weak.unwrap();
        let selected = ctx_copy_sel
            .state
            .borrow()
            .modbus_query
            .selected_indices
            .clone();
        if selected.is_empty() {
            return;
        }
        let src_tab = ui.get_active_modbus_tab() as usize;
        open_copy_dialog(&ui, &ctx_copy_sel, src_tab, &selected);
    });

    let ctx_pick = ctx.clone();
    let ui_weak = ui.as_weak();
    ui.on_dialog_pick_copy_tab(move |list_index| {
        let ui = ui_weak.unwrap();
        let st = ctx_pick.state.borrow();
        let target = st
            .modbus_query
            .copy_target_tabs
            .get(list_index as usize)
            .copied();
        drop(st);
        if let Some(target_tab) = target {
            copy_queries_to_tab(&ctx_pick, &ui, target_tab);
        }
    });

    let ui_weak = ui.as_weak();
    let ctx_confirm = ctx.clone();
    ui.on_dialog_confirm(move || {
        let ui = ui_weak.unwrap();
        if ui.get_dialog_kind() != DialogKind::NewTab {
            return;
        }
        let name = ui.get_dialog_name().trim().to_string();
        if name.is_empty() {
            set_query_hint(&ui, "请填写标签名称");
            return;
        }
        close_dialog(&ui);
        set_query_hint(&ui, "");
        let tabs = ctx_confirm.state.borrow().modbus_query.tabs.clone();
        tabs.push(default_tab(&name, false));
        ui.set_active_modbus_tab(tabs.row_count() as i32 - 1);
        clear_selection(&ctx_confirm, &ui);
        sync_query_layout(&ui, &ctx_confirm);
        sync_tab_strip_layout(&ui, &ctx_confirm);
        sync_active_tab_slave_id(&ui, &ctx_confirm);
        sync_active_query_items_to_ui(&ui, &ctx_confirm);
        touch_poll_policy(&ui, &ctx_confirm);
        persist_modbus_query(&ctx_confirm, &ui);
    });

    let ui_weak = ui.as_weak();
    ui.on_dialog_cancel(move || {
        close_dialog(&ui_weak.unwrap());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missed_poll_keeps_value_and_steps_the_dot() {
        let fresh = fold_query_poll(QueryCardStatus::Pending, QueryPollStatus::Ok);
        assert_eq!(fresh.status, QueryCardStatus::Ok);
        assert!(fresh.replace_result);

        let once = fold_query_poll(QueryCardStatus::Ok, QueryPollStatus::Failed);
        assert_eq!(once.status, QueryCardStatus::Missed);
        assert!(!once.replace_result);

        let twice = fold_query_poll(QueryCardStatus::Missed, QueryPollStatus::Failed);
        assert_eq!(twice.status, QueryCardStatus::Stalled);
        assert!(!twice.replace_result);

        let still = fold_query_poll(QueryCardStatus::Stalled, QueryPollStatus::Failed);
        assert_eq!(still.status, QueryCardStatus::Stalled);
        assert!(!still.replace_result);

        let back = fold_query_poll(QueryCardStatus::Stalled, QueryPollStatus::Ok);
        assert_eq!(back.status, QueryCardStatus::Ok);
        assert!(back.replace_result);

        let waiting = fold_query_poll(QueryCardStatus::Pending, QueryPollStatus::Failed);
        assert_eq!(waiting.status, QueryCardStatus::Pending);
        assert!(!waiting.replace_result);
    }

    #[test]
    fn drop_index_left_half_inserts_before_card() {
        // 3 列时卡片 0 的左半：插入到 0
        assert_eq!(drop_index_from_position(40.0, 20.0, 600.0, 5), 0);
    }

    #[test]
    fn drop_index_right_half_inserts_after_card() {
        // 卡片 0 的右半（宽 180）：插入到 1
        assert_eq!(drop_index_from_position(100.0, 20.0, 600.0, 5), 1);
    }

    #[test]
    fn drop_index_second_row_clamps_to_count() {
        // 第 2 行第 1 列左半 → index 3；只有 3 张时夹到 3
        assert_eq!(drop_index_from_position(40.0, 140.0, 600.0, 3), 3);
    }

    #[test]
    fn layout_constants_match_slint_modbus_layout() {
        assert_eq!(CARD_WIDTH + CARD_SPACING, 192.0);
        assert_eq!(CARD_HEIGHT + CARD_SPACING, 136.0);
        assert_eq!(cards_per_row(600.0), 3);
    }

    #[test]
    fn remap_selection_after_moving_forward() {
        // [0,1,2,3,4] 把 1 插到 4 前 → [0,2,3,1,4]
        assert_eq!(remap_index_after_reorder(0, 1, 4), 0);
        assert_eq!(remap_index_after_reorder(1, 1, 4), 3);
        assert_eq!(remap_index_after_reorder(2, 1, 4), 1);
        assert_eq!(remap_index_after_reorder(3, 1, 4), 2);
        assert_eq!(remap_index_after_reorder(4, 1, 4), 4);
    }

    #[test]
    fn remap_selection_after_moving_backward() {
        // [0,1,2,3,4] 把 3 插到 1 前 → [0,3,1,2,4]
        assert_eq!(remap_index_after_reorder(0, 3, 1), 0);
        assert_eq!(remap_index_after_reorder(1, 3, 1), 2);
        assert_eq!(remap_index_after_reorder(2, 3, 1), 3);
        assert_eq!(remap_index_after_reorder(3, 3, 1), 1);
        assert_eq!(remap_index_after_reorder(4, 3, 1), 4);
    }

    #[test]
    fn remap_noop_when_drop_on_self() {
        assert_eq!(remap_index_after_reorder(2, 2, 2), 2);
        assert_eq!(remap_index_after_reorder(2, 2, 3), 2);
    }
}
