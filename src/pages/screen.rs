//! Display 页：听周围主机发给磁吸屏的 `0x80` / `0x81`，按主机名列出。
//! 20 秒没再听到变黄，40 秒变红，60 秒从列表移除。

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel};

use crate::pages::set_app_page;
use crate::services::ble::ScreenHostView;
use crate::services::display::screen::{Realtime, Settings};
use crate::state::{AppContext, AppPage};
use crate::ui::{MainWindow, ScreenHostRow};

struct PulseTimers {
    realtime: Rc<Timer>,
    settings: Rc<Timer>,
    bind: Rc<Timer>,
    realtime_fresh: Rc<Timer>,
    settings_fresh: Rc<Timer>,
    bind_fresh: Rc<Timer>,
}

thread_local! {
    static PULSE: RefCell<Option<PulseTimers>> = const { RefCell::new(None) };
}

pub fn wire(ui: &MainWindow, ctx: &AppContext) {
    PULSE.with(|slot| {
        *slot.borrow_mut() = Some(PulseTimers {
            realtime: Rc::new(Timer::default()),
            settings: Rc::new(Timer::default()),
            bind: Rc::new(Timer::default()),
            realtime_fresh: Rc::new(Timer::default()),
            settings_fresh: Rc::new(Timer::default()),
            bind_fresh: Rc::new(Timer::default()),
        });
    });
    let age_timer = Rc::new(Timer::default());
    let age_keep = age_timer.clone();
    let ui_age = ui.as_weak();
    let ctx_age = ctx.clone();
    age_timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
        ctx_age.ble.drop_stale_screen_hosts();
        let Some(ui) = ui_age.upgrade() else {
            return;
        };
        if ui.get_current_page() != AppPage::Screen {
            return;
        }
        refresh(&ui, &ctx_age);
    });

    let ui_weak = ui.as_weak();
    let ctx_select = ctx.clone();
    ui.on_screen_select(move |address| {
        let _hold = age_keep.clone();
        let ui = ui_weak.unwrap();
        ui.set_screen_selected(address);
        refresh(&ui, &ctx_select);
    });

    let ui_query = ui.as_weak();
    let ctx_query = ctx.clone();
    ui.on_screen_query_edited(move || {
        let ui = ui_query.unwrap();
        refresh(&ui, &ctx_query);
    });
}

pub fn refresh(ui: &MainWindow, ctx: &AppContext) {
    ctx.ble.drop_stale_screen_hosts();
    let hosts = ctx.ble.screen_hosts();
    let selected = ui.get_screen_selected().to_string();
    let selected_live = hosts.iter().any(|host| host.address == selected);
    if !selected.is_empty() && !selected_live {
        ui.set_screen_selected("".into());
    }
    let selected = if selected_live {
        selected
    } else {
        String::new()
    };

    let query = ui.get_screen_query().to_string();
    let rows: Vec<ScreenHostRow> = hosts
        .iter()
        .filter(|host| host_matches(&host.name, &host.address, host_soc(host), &query))
        .map(|host| ScreenHostRow {
            address: host.address.clone().into(),
            name: host.name.clone().into(),
            rssi: format!("{} dBm", host.rssi).into(),
            soc: host_soc_text(host).into(),
            link: link_level(host.silent),
        })
        .collect();
    let empty = if !rows.is_empty() {
        ""
    } else if hosts.is_empty() {
        "还没有听到屏幕广播"
    } else {
        "没有匹配的主机"
    };
    ui.set_screen_empty(empty.into());
    if hosts_changed(ui, &rows) {
        ui.set_screen_hosts(ModelRc::new(VecModel::from(rows)));
    }

    match hosts.iter().find(|host| host.address == selected) {
        Some(host) => apply_detail(ui, host),
        None => clear_detail(ui),
    }
}

pub fn ensure_listening(ui: &MainWindow, ctx: &AppContext) {
    // 已连接时 worker 在后台听屏幕广播，这里再开扫描会把连接拆掉。
    if !ctx.ble.is_connected() && !ctx.ble.is_connecting() && !ctx.ble.is_scanning() {
        ctx.ble.start_scan();
        if ctx.ble.ui_page() != AppPage::Screen {
            set_app_page(ui, ctx, AppPage::Screen);
            return;
        }
    }
    refresh(ui, ctx);
}

fn apply_detail(ui: &MainWindow, host: &ScreenHostView) {
    if let Some(plain) = host.realtime {
        let frame = Realtime::unpack(&plain);
        ui.set_screen_has_realtime(true);
        ui.set_screen_soc(frame.soc.to_string().into());
        ui.set_screen_soc_value(i32::from(frame.soc));
        ui.set_screen_minutes(frame.charge_minutes.to_string().into());
        ui.set_screen_input_power(frame.input_power.to_string().into());
        ui.set_screen_output_power(frame.output_power.to_string().into());
        let charge = (frame.status >> 2) & 0x03;
        ui.set_screen_charging(charge == 1);
        ui.set_screen_charge_text(
            match charge {
                1 => "充电中",
                2 => "放电",
                _ => "未充电",
            }
            .into(),
        );
        ui.set_screen_pv_online(frame.energy_line & 256 != 0);
        ui.set_screen_grid_online(frame.energy_line & 512 != 0);
        ui.set_screen_storm((frame.status >> 4) & 0x03 == 1);
        ui.set_screen_alarm(frame.status & 1 != 0);
    } else {
        ui.set_screen_has_realtime(false);
    }

    if let Some(plain) = host.settings {
        let frame = Settings::unpack(&plain);
        ui.set_screen_has_settings(true);
        ui.set_screen_clock(clock_text(frame.timestamp).into());
        ui.set_screen_money(frame.money.to_string().into());
        ui.set_screen_outage(frame.outage_count.to_string().into());
        ui.set_screen_sleep_text(sleep_text(frame.display_config).into());
        ui.set_screen_temp_text(temp_text(frame.display_config).into());
        ui.set_screen_fast(icon_pair(frame.icons, 0));
        ui.set_screen_quiet(icon_pair(frame.icons, 2));
        ui.set_screen_eco(icon_pair(frame.icons, 4));
        ui.set_screen_backup(icon_pair(frame.icons, 6));
        ui.set_screen_high_power(frame.work_config & 0x80 != 0);
        ui.set_screen_memory(frame.work_config & 0x100 != 0);
    } else {
        ui.set_screen_has_settings(false);
    }

    if let Some(plain) = host.bind {
        ui.set_screen_has_bind(true);
        ui.set_screen_bind_cmd(bind_cmd_text(plain[0]).into());
        let mac = [plain[1], plain[2], plain[3], plain[4], plain[5], plain[6]];
        ui.set_screen_bind_mac(crate::services::display::format_mac(&mac).into());
    } else {
        ui.set_screen_has_bind(false);
    }
    note_pulses(ui, host);
}

fn clear_detail(ui: &MainWindow) {
    ui.set_screen_has_realtime(false);
    ui.set_screen_has_settings(false);
    ui.set_screen_has_bind(false);
    ui.set_screen_pulse_host("".into());
    ui.set_screen_realtime_lit(false);
    ui.set_screen_settings_lit(false);
    ui.set_screen_bind_lit(false);
    ui.set_screen_realtime_fresh(false);
    ui.set_screen_settings_fresh(false);
    ui.set_screen_bind_fresh(false);
}

fn note_pulses(ui: &MainWindow, host: &ScreenHostView) {
    if ui.get_screen_pulse_host().as_str() != host.address {
        ui.set_screen_pulse_host(host.address.clone().into());
        ui.set_screen_realtime_seq(host.realtime_seq as i32);
        ui.set_screen_settings_seq(host.settings_seq as i32);
        ui.set_screen_bind_seq(host.bind_seq as i32);
        ui.set_screen_realtime_fresh_seq(host.realtime_fresh_seq as i32);
        ui.set_screen_settings_fresh_seq(host.settings_fresh_seq as i32);
        ui.set_screen_bind_fresh_seq(host.bind_fresh_seq as i32);
        return;
    }
    pulse(
        ui,
        host.realtime_seq,
        ui.get_screen_realtime_seq(),
        Pulse::Realtime,
    );
    pulse(
        ui,
        host.settings_seq,
        ui.get_screen_settings_seq(),
        Pulse::Settings,
    );
    pulse(ui, host.bind_seq, ui.get_screen_bind_seq(), Pulse::Bind);
    pulse(
        ui,
        host.realtime_fresh_seq,
        ui.get_screen_realtime_fresh_seq(),
        Pulse::RealtimeFresh,
    );
    pulse(
        ui,
        host.settings_fresh_seq,
        ui.get_screen_settings_fresh_seq(),
        Pulse::SettingsFresh,
    );
    pulse(
        ui,
        host.bind_fresh_seq,
        ui.get_screen_bind_fresh_seq(),
        Pulse::BindFresh,
    );
}

#[derive(Clone, Copy)]
enum Pulse {
    Realtime,
    Settings,
    Bind,
    RealtimeFresh,
    SettingsFresh,
    BindFresh,
}

fn pulse(ui: &MainWindow, seq: u32, previous: i32, kind: Pulse) {
    let seq = seq as i32;
    if seq == previous {
        return;
    }
    let weak = ui.as_weak();
    PULSE.with(|slot| {
        let guard = slot.borrow();
        let Some(timers) = guard.as_ref() else {
            return;
        };
        let timer = match kind {
            Pulse::Realtime => {
                ui.set_screen_realtime_seq(seq);
                ui.set_screen_realtime_lit(true);
                timers.realtime.clone()
            }
            Pulse::Settings => {
                ui.set_screen_settings_seq(seq);
                ui.set_screen_settings_lit(true);
                timers.settings.clone()
            }
            Pulse::Bind => {
                ui.set_screen_bind_seq(seq);
                ui.set_screen_bind_lit(true);
                timers.bind.clone()
            }
            Pulse::RealtimeFresh => {
                ui.set_screen_realtime_fresh_seq(seq);
                ui.set_screen_realtime_fresh(true);
                timers.realtime_fresh.clone()
            }
            Pulse::SettingsFresh => {
                ui.set_screen_settings_fresh_seq(seq);
                ui.set_screen_settings_fresh(true);
                timers.settings_fresh.clone()
            }
            Pulse::BindFresh => {
                ui.set_screen_bind_fresh_seq(seq);
                ui.set_screen_bind_fresh(true);
                timers.bind_fresh.clone()
            }
        };
        timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(200),
            move || {
                let Some(ui) = weak.upgrade() else {
                    return;
                };
                match kind {
                    Pulse::Realtime => ui.set_screen_realtime_lit(false),
                    Pulse::Settings => ui.set_screen_settings_lit(false),
                    Pulse::Bind => ui.set_screen_bind_lit(false),
                    Pulse::RealtimeFresh => ui.set_screen_realtime_fresh(false),
                    Pulse::SettingsFresh => ui.set_screen_settings_fresh(false),
                    Pulse::BindFresh => ui.set_screen_bind_fresh(false),
                }
            },
        );
    });
}

fn bind_cmd_text(cmd: u8) -> String {
    match cmd {
        1 => "绑定".into(),
        2 => "解绑".into(),
        other => format!("未知 {other}"),
    }
}

fn hosts_changed(ui: &MainWindow, rows: &[ScreenHostRow]) -> bool {
    let current = ui.get_screen_hosts();
    if current.row_count() != rows.len() {
        return true;
    }
    for (index, row) in rows.iter().enumerate() {
        let Some(old) = current.row_data(index) else {
            return true;
        };
        if old.address != row.address
            || old.name != row.name
            || old.rssi != row.rssi
            || old.soc != row.soc
            || old.link != row.link
        {
            return true;
        }
    }
    false
}

fn link_level(silent: Duration) -> i32 {
    let secs = silent.as_secs();
    if secs >= 40 {
        2
    } else if secs >= 20 {
        1
    } else {
        0
    }
}

fn host_soc(host: &ScreenHostView) -> Option<u8> {
    host.realtime.map(|plain| Realtime::unpack(&plain).soc)
}

fn host_soc_text(host: &ScreenHostView) -> String {
    host_soc(host)
        .map(|soc| format!("{soc}%"))
        .unwrap_or_default()
}

fn host_matches(name: &str, address: &str, soc: Option<u8>, query: &str) -> bool {
    let query = query.trim();
    if query.is_empty() {
        return true;
    }
    let query = query.to_ascii_lowercase();
    if name.to_ascii_lowercase().contains(&query) {
        return true;
    }
    if soc.is_some_and(|soc| {
        let text = format!("{soc}%");
        text.contains(&query) || soc.to_string().contains(query.trim_end_matches('%'))
    }) {
        return true;
    }
    let address = address.to_ascii_lowercase();
    if address.contains(&query) {
        return true;
    }
    let query_hex: String = query.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if query_hex.is_empty() {
        return false;
    }
    let address_hex: String = address.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    address_hex.contains(&query_hex)
}

fn icon_pair(icons: u8, shift: u8) -> i32 {
    i32::from((icons >> shift) & 0x03)
}

fn sleep_text(config: u8) -> &'static str {
    match config & 0x0f {
        1 => "15 秒",
        2 => "30 秒",
        3 => "1 分",
        4 => "5 分",
        5 => "常亮",
        _ => "无效",
    }
}

fn temp_text(config: u8) -> &'static str {
    match (config >> 4) & 0x03 {
        1 => "℃",
        2 => "℉",
        _ => "无效",
    }
}

#[cfg(test)]
mod tests {
    use super::host_matches;

    #[test]
    fn filter_matches_name_or_mac() {
        assert!(host_matches("DispHost", "AC:A7:04:22:2E:4A", Some(80), ""));
        assert!(host_matches(
            "DispHost",
            "AC:A7:04:22:2E:4A",
            Some(80),
            "disp"
        ));
        assert!(host_matches(
            "DispHost",
            "AC:A7:04:22:2E:4A",
            Some(80),
            "ac:a7"
        ));
        assert!(host_matches(
            "DispHost",
            "AC:A7:04:22:2E:4A",
            Some(80),
            "aca704"
        ));
        assert!(host_matches(
            "DispHost",
            "AC:A7:04:22:2E:4A",
            Some(80),
            "80%"
        ));
        assert!(host_matches("AP300", "44:B1:76:B3:C4:E6", Some(12), "12"));
        assert!(!host_matches(
            "DispHost",
            "AC:A7:04:22:2E:4A",
            Some(80),
            "ap300"
        ));
    }
}

fn clock_text(timestamp: u32) -> String {
    if timestamp == 0 {
        return "关闭".into();
    }
    chrono::DateTime::from_timestamp(i64::from(timestamp), 0)
        .map(|time| time.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "无效".into())
}
