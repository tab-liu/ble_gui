//! 外部设备页：21000 组网列表、6000 电池汇总，电池包可点进 6100 / 6300 详情。

use slint::ComponentHandle;

use crate::services::ble::modbus::PackSelection;
use crate::services::ble::notify_poll;
use crate::state::AppContext;
use crate::ui::MainWindow;
use crate::ui::bindings::refresh_external_devices;

pub fn wire(ui: &MainWindow, ctx: &AppContext) {
    let ui_weak = ui.as_weak();
    let ctx_open = ctx.clone();
    ui.on_open_pack_detail(move |index| {
        let ui = ui_weak.unwrap();
        open_pack_detail(&ui, &ctx_open, index);
    });

    let ui_weak = ui.as_weak();
    let ctx_summary = ctx.clone();
    ui.on_open_pack_summary(move || {
        let ui = ui_weak.unwrap();
        open_pack_summary(&ui, &ctx_summary);
    });

    let ui_weak = ui.as_weak();
    let ctx_close = ctx.clone();
    ui.on_close_pack_detail(move || {
        let ui = ui_weak.unwrap();
        close_pack_detail(&ui, &ctx_close);
    });
}

fn open_pack_detail(ui: &MainWindow, ctx: &AppContext, index: i32) {
    if index < 0 {
        return;
    }
    let live = ctx.modbus.shared_live();
    let Ok(mut inner) = live.lock() else {
        return;
    };
    let Some(dev) = inner.sub_devices.get(index as usize) else {
        return;
    };
    if !dev.is_battery_pack() {
        return;
    }
    inner.pack.selected = Some(PackSelection::from_device(dev));
    inner.pack.detail_valid = false;
    inner.pack.detail_status = "正在读取电池包…".into();
    inner.pack.route_slave = None;
    drop(inner);
    notify_poll(&ctx.ble.shared_poll_policy());
    refresh_external_devices(ui, &ctx.modbus);
}

fn open_pack_summary(ui: &MainWindow, ctx: &AppContext) {
    let live = ctx.modbus.shared_live();
    let Ok(mut inner) = live.lock() else {
        return;
    };
    if let Some(dev) = inner.sub_devices.iter().find(|dev| dev.is_battery_pack()) {
        inner.pack.selected = Some(PackSelection::from_device(dev));
    } else {
        inner.pack.selected = Some(PackSelection {
            sn: 0,
            slave_addr: 0,
            dev_type: 4000,
            type_name: "电池包".into(),
        });
    }
    inner.pack.detail_valid = false;
    inner.pack.detail_status = "正在读取电池包…".into();
    inner.pack.route_slave = None;
    drop(inner);
    notify_poll(&ctx.ble.shared_poll_policy());
    refresh_external_devices(ui, &ctx.modbus);
}

fn close_pack_detail(ui: &MainWindow, ctx: &AppContext) {
    let live = ctx.modbus.shared_live();
    if let Ok(mut inner) = live.lock() {
        inner.pack.selected = None;
        inner.pack.detail_valid = false;
        inner.pack.detail_status.clear();
        inner.pack.route_slave = None;
    }
    refresh_external_devices(ui, &ctx.modbus);
}
