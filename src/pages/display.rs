//! Display 页：字段变更后稍等一会儿，把当前整帧发给 DispHost。
//! 「当前时间」打开时，每秒重写 0x81 的时间戳；「关闭时间」把时间戳写成 0。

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

    let charge_anim = Rc::new(Timer::default());
    let charge_anim_keep = charge_anim.clone();
    let ui_charge = ui.as_weak();
    charge_anim.start(TimerMode::Repeated, Duration::from_millis(40), move || {
        let Some(ui) = ui_charge.upgrade() else {
            return;
        };
        ui.set_display_charge_fill(advance_charge_fill(
            ui.get_display_charge_status() == 1,
            ui.get_display_soc(),
            ui.get_display_charge_fill(),
        ));
        ui.set_screen_charge_fill(advance_charge_fill(
            ui.get_screen_charging(),
            ui.get_screen_soc_value(),
            ui.get_screen_charge_fill(),
        ));
    });

    let realtime_timer = Rc::new(Timer::default());
    let ctx_realtime = ctx.clone();
    let realtime_wait = realtime_timer.clone();
    ui.on_display_realtime_edited(move |soc, minutes, energy, input, output, status| {
        let _hold_anim = charge_anim_keep.clone();
        ctx_realtime
            .display
            .set_realtime(soc, minutes, energy, input, output, status);
        let ctx_flush = ctx_realtime.clone();
        realtime_wait.start(
            TimerMode::SingleShot,
            Duration::from_millis(180),
            move || {
                ctx_flush.display.flush_realtime(&ctx_flush.ble);
            },
        );
    });

    let settings_timer = Rc::new(Timer::default());
    let ctx_settings = ctx.clone();
    let ui_settings = ui.as_weak();
    let settings_wait = settings_timer.clone();
    ui.on_display_settings_edited(
        move |year,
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
              icons| {
            let ui = ui_settings.unwrap();
            let (year, month, day, hour, minute, second) = if ui.get_display_follow_now() {
                fill_clock(&ui);
                (
                    ui.get_display_year(),
                    ui.get_display_month(),
                    ui.get_display_day(),
                    ui.get_display_hour(),
                    ui.get_display_minute(),
                    ui.get_display_second(),
                )
            } else {
                (year, month, day, hour, minute, second)
            };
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
            if ui.get_display_time_closed() {
                ctx_settings.display.force_timestamp(0);
            }
            let ctx_flush = ctx_settings.clone();
            settings_wait.start(
                TimerMode::SingleShot,
                Duration::from_millis(180),
                move || {
                    ctx_flush.display.flush_settings(&ctx_flush.ble);
                },
            );
        },
    );

    let clock_timer = Rc::new(Timer::default());
    let clock_for_follow = clock_timer.clone();
    let clock_for_close = clock_timer.clone();
    let ui_follow = ui.as_weak();
    let ctx_follow = ctx.clone();
    ui.on_display_follow_changed(move |on| {
        if !on {
            clock_for_follow.stop();
            return;
        }
        let ui_tick = ui_follow.clone();
        let ctx_tick = ctx_follow.clone();
        let push_now = move |ui: &MainWindow, ctx: &AppContext| {
            fill_clock(ui);
            if let Err(err) = ctx.display.set_clock(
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
            ctx.display.flush_settings(&ctx.ble);
        };
        if let Some(ui) = ui_follow.upgrade() {
            push_now(&ui, &ctx_follow);
        }
        clock_for_follow.start(TimerMode::Repeated, Duration::from_secs(1), move || {
            let Some(ui) = ui_tick.upgrade() else {
                return;
            };
            if !ui.get_display_follow_now() {
                return;
            }
            push_now(&ui, &ctx_tick);
        });
    });

    let ctx_close = ctx.clone();
    let ui_close = ui.as_weak();
    ui.on_display_close_time(move |closed| {
        clock_for_close.stop();
        if closed {
            ctx_close.display.force_timestamp(0);
            ctx_close.display.flush_settings(&ctx_close.ble);
            return;
        }
        let Some(ui) = ui_close.upgrade() else {
            return;
        };
        if let Err(err) = ctx_close.display.set_clock(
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
        ctx_close.display.flush_settings(&ctx_close.ble);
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

fn advance_charge_fill(charging: bool, soc_percent: i32, fill: f32) -> f32 {
    let soc = (soc_percent.clamp(0, 100) as f32) / 100.0;
    if !charging || soc >= 1.0 {
        return soc;
    }
    let mut fill = if fill < soc || fill >= 1.0 { soc } else { fill };
    // 约 2 秒从当前电量涨到满，停在满格一帧后再回到当前电量。
    fill += (1.0 - soc) / 50.0;
    if fill > 1.0 { 1.0 } else { fill }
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
