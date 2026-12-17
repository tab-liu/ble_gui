//! Display 页：字段变更后稍等一会儿，把当前整帧发给 DispHost。

use std::rc::Rc;
use std::time::Duration;

use chrono::{Datelike, Timelike};
use slint::{ComponentHandle, Timer, TimerMode};

use crate::services::display::DisplayService;
use crate::state::AppContext;
use crate::ui::MainWindow;

pub fn refresh(ui: &MainWindow, display: &DisplayService) {
    apply(ui, &display.snapshot());
}

fn apply(ui: &MainWindow, snap: &crate::services::display::DisplaySnapshot) {
    ui.set_display_local_mac(snap.local_mac.clone().into());
    ui.set_display_status(snap.status.clone().into());
    if ui.get_display_adv_on() != snap.advertising {
        ui.set_display_adv_on(snap.advertising);
    }
}

pub fn wire(ui: &MainWindow, ctx: &AppContext) {
    fill_clock(ui);
    ctx.display.set_realtime(50, 0, 0, 0, 0, 0);
    let _ = ctx.display.set_settings(
        ui.get_display_year(),
        ui.get_display_month(),
        ui.get_display_day(),
        ui.get_display_hour(),
        ui.get_display_minute(),
        ui.get_display_second(),
        0,
        0,
        0,
        21,
        0,
        170,
    );

    let ui_hook = ui.as_weak();
    ctx.display
        .set_refresh_hook(std::sync::Arc::new(move |snap| {
            let ui_hook = ui_hook.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = ui_hook.upgrade() {
                    apply(&ui, &snap);
                }
            });
        }));

    let realtime_timer = Rc::new(Timer::default());
    let ctx_realtime = ctx.clone();
    let realtime_wait = realtime_timer.clone();
    ui.on_display_realtime_edited(move |soc, minutes, energy, input, output, status| {
        ctx_realtime
            .display
            .set_realtime(soc, minutes, energy, input, output, status);
        let ctx_flush = ctx_realtime.clone();
        realtime_wait.start(TimerMode::SingleShot, Duration::from_millis(180), move || {
            ctx_flush.display.flush_realtime(&ctx_flush.ble);
        });
    });

    let settings_timer = Rc::new(Timer::default());
    let ctx_settings = ctx.clone();
    let ui_settings = ui.as_weak();
    let settings_wait = settings_timer.clone();
    ui.on_display_settings_edited(
        move |year, month, day, hour, minute, second, work, money, outage, display_cfg, work_cfg, icons| {
            let ui = ui_settings.unwrap();
            if let Err(err) = ctx_settings.display.set_settings(
                year,
                month,
                day,
                hour,
                minute,
                second,
                work,
                money,
                outage,
                display_cfg,
                work_cfg,
                icons,
            ) {
                ui.set_display_status(err.into());
                return;
            }
            let ctx_flush = ctx_settings.clone();
            settings_wait.start(TimerMode::SingleShot, Duration::from_millis(180), move || {
                ctx_flush.display.flush_settings(&ctx_flush.ble);
            });
        },
    );

    let ui_now = ui.as_weak();
    let ctx_now = ctx.clone();
    ui.on_display_use_now(move || {
        let ui = ui_now.unwrap();
        fill_clock(&ui);
        if let Err(err) = ctx_now.display.set_clock(
            ui.get_display_year(),
            ui.get_display_month(),
            ui.get_display_day(),
            ui.get_display_hour(),
            ui.get_display_minute(),
            ui.get_display_second(),
        ) {
            ui.set_display_status(err.into());
            return;
        }
        ctx_now.display.flush_settings(&ctx_now.ble);
    });

    let ui_quick = ui.as_weak();
    let ctx_quick = ctx.clone();
    ui.on_display_quick_pair(move || {
        let ui = ui_quick.unwrap();
        ctx_quick.display.quick_pair(&ctx_quick.ble);
        refresh(&ui, &ctx_quick.display);
    });

    let ui_unbind = ui.as_weak();
    let ctx_unbind = ctx.clone();
    ui.on_display_quick_unbind(move || {
        let ui = ui_unbind.unwrap();
        ctx_unbind.display.quick_unbind(&ctx_unbind.ble);
        refresh(&ui, &ctx_unbind.display);
    });

    let ui_adv = ui.as_weak();
    let ctx_adv = ctx.clone();
    ui.on_display_adv_toggled(move |on| {
        let ui = ui_adv.unwrap();
        ctx_adv.display.set_advertising(on);
        ctx_adv.display.flush_adv(&ctx_adv.ble);
        refresh(&ui, &ctx_adv.display);
    });

    refresh(ui, &ctx.display);
}

fn fill_clock(ui: &MainWindow) {
    let now = chrono::Local::now();
    ui.set_display_year(now.year());
    ui.set_display_month(now.month() as i32);
    ui.set_display_day(now.day() as i32);
    ui.set_display_hour(now.hour() as i32);
    ui.set_display_minute(now.minute() as i32);
    ui.set_display_second(now.second() as i32);
}
