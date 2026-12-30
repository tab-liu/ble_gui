//! 添加/编辑查询与配置时的变量选择：搜索、分类、地址落到整段变量。

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::services::ble::modbus::{
    parse_register_address, parse_register_count, parse_scale, value_type_from_index,
    value_type_to_index,
};
use crate::services::modbus_catalog::{CatalogVar, override_from_form};
use crate::state::AppContext;
use crate::ui::{CatalogMatch, MainWindow};

const MATCH_LIMIT: usize = 80;

pub fn wire(ui: &MainWindow, ctx: &AppContext) {
    refresh_picker(ui, ctx);

    let ui_weak = ui.as_weak();
    let ctx_search = ctx.clone();
    ui.on_catalog_search_edited(move |text| {
        let ui = ui_weak.unwrap();
        {
            let mut cat = ctx_search.catalog.borrow_mut();
            cat.search = text.to_string();
            cat.refilter();
        }
        refresh_matches(&ui, &ctx_search);
    });

    let ui_weak = ui.as_weak();
    let ctx_cat = ctx.clone();
    ui.on_catalog_category_selected(move |index| {
        let ui = ui_weak.unwrap();
        {
            let mut cat = ctx_cat.catalog.borrow_mut();
            cat.category_index = index;
            cat.section_index = 0;
            cat.refilter();
        }
        refresh_picker(&ui, &ctx_cat);
    });

    let ui_weak = ui.as_weak();
    let ctx_sec = ctx.clone();
    ui.on_catalog_section_selected(move |index| {
        let ui = ui_weak.unwrap();
        {
            let mut cat = ctx_sec.catalog.borrow_mut();
            cat.section_index = index;
            cat.refilter();
        }
        refresh_matches(&ui, &ctx_sec);
    });

    let ui_weak = ui.as_weak();
    let ctx_pick = ctx.clone();
    ui.on_catalog_pick_match(move |index| {
        let ui = ui_weak.unwrap();
        apply_match(&ui, &ctx_pick, index as usize);
    });

    let ui_weak = ui.as_weak();
    let ctx_reg = ctx.clone();
    ui.on_catalog_register_committed(move || {
        let ui = ui_weak.unwrap();
        snap_register(&ui, &ctx_reg);
    });

    let ui_weak = ui.as_weak();
    let ctx_imp = ctx.clone();
    ui.on_catalog_import_current(move || {
        let ui = ui_weak.unwrap();
        let items = ctx_imp.live_catalog_overrides();
        ctx_imp.catalog.borrow_mut().import_items(&items);
        refresh_picker(&ui, &ctx_imp);
        ui.set_catalog_match_hint(format!("已从当前标签导入 {} 项", items.len()).into());
    });
}

pub fn reset_picker(ui: &MainWindow, ctx: &AppContext) {
    {
        let mut cat = ctx.catalog.borrow_mut();
        cat.search.clear();
        cat.category_index = 0;
        cat.section_index = 0;
        cat.refilter();
    }
    ui.set_catalog_search(SharedString::default());
    ui.set_catalog_match_hint(SharedString::default());
    refresh_picker(ui, ctx);
    highlight_current_register(ui, ctx);
}

pub fn remember_query_form(ui: &MainWindow, ctx: &AppContext) {
    let name = ui.get_query_form_name().to_string();
    let register = ui.get_query_form_register().to_string();
    let value_type = value_type_from_index(ui.get_query_form_value_type_index());
    let count = parse_register_count(ui.get_query_form_register_count().as_str(), 1) as i32;
    let scale = parse_scale(ui.get_query_form_scale().as_str()) as i32;
    if let Some(item) = override_from_form(&name, &register, value_type, count, scale) {
        ctx.catalog.borrow_mut().remember_edit(item);
    }
}

pub fn remember_config_form(ui: &MainWindow, ctx: &AppContext) {
    let name = ui.get_config_form_name().to_string();
    let register = ui.get_config_form_register().to_string();
    let value_type = value_type_from_index(ui.get_config_form_value_type_index());
    let count = ui
        .get_config_form_register_count()
        .to_string()
        .trim()
        .parse::<i32>()
        .unwrap_or(1)
        .max(1);
    if let Some(item) = override_from_form(&name, &register, value_type, count, 1) {
        ctx.catalog.borrow_mut().remember_edit(item);
    }
}

fn refresh_picker(ui: &MainWindow, ctx: &AppContext) {
    let cat = ctx.catalog.borrow();
    ui.set_catalog_status(cat.status.clone().into());
    ui.set_catalog_categories(string_model(cat.categories()));
    ui.set_catalog_category_index(cat.category_index);
    ui.set_catalog_sections(string_model(cat.sections()));
    ui.set_catalog_section_index(cat.section_index);
    drop(cat);
    refresh_matches(ui, ctx);
}

fn refresh_matches(ui: &MainWindow, ctx: &AppContext) {
    let cat = ctx.catalog.borrow();
    let total = cat.filtered.len();
    let matches: Vec<CatalogMatch> = cat
        .filtered
        .iter()
        .take(MATCH_LIMIT)
        .filter_map(|&i| cat.vars.get(i))
        .map(|var| CatalogMatch {
            label: var.match_label().into(),
        })
        .collect();
    let hint = if total > MATCH_LIMIT {
        format!("显示前 {MATCH_LIMIT} 条，共 {total} 条，可继续搜索或选分类")
    } else if total > 0 {
        format!("{total} 个变量")
    } else {
        String::new()
    };
    ui.set_catalog_matches(ModelRc::new(VecModel::from(matches)));
    if ui.get_catalog_match_hint().is_empty() || hint.contains("个变量") || hint.contains("显示前")
    {
        ui.set_catalog_match_hint(hint.into());
    }
}

fn apply_match(ui: &MainWindow, ctx: &AppContext, match_index: usize) {
    let cat = ctx.catalog.borrow();
    let Some(&var_index) = cat.filtered.get(match_index) else {
        return;
    };
    let Some(var) = cat.vars.get(var_index).cloned() else {
        return;
    };
    drop(cat);
    fill_form(ui, &var);
    ui.set_catalog_selected_match(match_index as i32);
}

fn snap_register(ui: &MainWindow, ctx: &AppContext) {
    let text = if ui.get_show_add_query_form() {
        ui.get_query_form_register().to_string()
    } else if ui.get_show_add_config_form() {
        ui.get_config_form_register().to_string()
    } else {
        return;
    };
    let Ok(addr) = parse_register_address(&text) else {
        return;
    };
    let cat = ctx.catalog.borrow();
    let Some(var) = cat.find_by_address(addr).cloned() else {
        return;
    };
    drop(cat);
    fill_form(ui, &var);
    highlight_var(ui, ctx, var.start);
}

fn highlight_current_register(ui: &MainWindow, ctx: &AppContext) {
    let text = if ui.get_show_add_query_form() {
        ui.get_query_form_register().to_string()
    } else if ui.get_show_add_config_form() {
        ui.get_config_form_register().to_string()
    } else {
        return;
    };
    let Ok(addr) = parse_register_address(&text) else {
        ui.set_catalog_selected_match(-1);
        return;
    };
    if let Some(var) = ctx.catalog.borrow().find_by_address(addr) {
        highlight_var(ui, ctx, var.start);
    } else {
        ui.set_catalog_selected_match(-1);
    }
}

fn highlight_var(ui: &MainWindow, ctx: &AppContext, start: u16) {
    let cat = ctx.catalog.borrow();
    let selected = cat
        .filtered
        .iter()
        .take(MATCH_LIMIT)
        .position(|&i| cat.vars.get(i).is_some_and(|v| v.start == start))
        .map(|i| i as i32)
        .unwrap_or(-1);
    ui.set_catalog_selected_match(selected);
}

fn fill_form(ui: &MainWindow, var: &CatalogVar) {
    let name = if var.name.is_empty() {
        var.var_name.clone()
    } else {
        var.name.clone()
    };
    if ui.get_show_add_query_form() {
        ui.set_query_form_name(name.into());
        ui.set_query_form_register(var.start.to_string().into());
        ui.set_query_form_value_type_index(value_type_to_index(var.value_type));
        ui.set_query_form_register_count(var.count.to_string().into());
        ui.set_query_form_scale(var.scale.to_string().into());
    } else if ui.get_show_add_config_form() {
        ui.set_config_form_name(name.into());
        ui.set_config_form_register(var.start.to_string().into());
        ui.set_config_form_value_type_index(value_type_to_index(var.value_type));
        ui.set_config_form_register_count(var.count.to_string().into());
    }
}

fn string_model(items: Vec<String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        items
            .into_iter()
            .map(SharedString::from)
            .collect::<Vec<_>>(),
    ))
}
