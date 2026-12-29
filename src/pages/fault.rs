//! 故障告警页：主控当前故障/告警按 bit 解析，历史日志按页读取。

use slint::ComponentHandle;

use crate::pages::set_app_page;
use crate::services::poll_sync::sync_poll_policy;
use crate::state::{AppContext, AppPage};
use crate::ui::bindings::refresh_fault_page;
use crate::ui::MainWindow;

pub fn wire(ui: &MainWindow, ctx: &AppContext) {
    let ui_weak = ui.as_weak();
    let ctx_open = ctx.clone();
    ui.on_open_fault_page(move || {
        let ui = ui_weak.unwrap();
        set_app_page(&ui, &ctx_open, AppPage::Fault);
        refresh_fault_page(&ui, &ctx_open.modbus);
    });

    let ui_weak = ui.as_weak();
    let ctx_prev = ctx.clone();
    ui.on_fault_history_prev(move || {
        let ui = ui_weak.unwrap();
        change_history_page(&ui, &ctx_prev, -1);
    });

    let ui_weak = ui.as_weak();
    let ctx_next = ctx.clone();
    ui.on_fault_history_next(move || {
        let ui = ui_weak.unwrap();
        change_history_page(&ui, &ctx_next, 1);
    });
}

fn change_history_page(ui: &MainWindow, ctx: &AppContext, delta: i32) {
    let live = ctx.modbus.shared_live();
    let Ok(mut inner) = live.lock() else {
        return;
    };
    let total = inner.fault.history_total_pages;
    let current = inner.fault.history_page as i32;
    let next = (current + delta).max(0);
    if total > 0 && next >= total as i32 {
        return;
    }
    inner.fault.history_page = next as u16;
    inner.fault.history_valid = false;
    inner.fault.history_page_written = None;
    drop(inner);
    sync_poll_policy(ui, ctx);
    refresh_fault_page(ui, &ctx.modbus);
}
