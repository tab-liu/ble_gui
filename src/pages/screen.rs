//! Display 页：听周围主机发给磁吸屏的 `0x80` / `0x81`，按主机名列出。

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::pages::set_app_page;
use crate::services::ble::ScreenHostView;
use crate::services::display::screen::{Realtime, Settings};
use crate::state::{AppContext, AppPage};
use crate::ui::{MainWindow, ScreenHostRow};

pub fn wire(ui: &MainWindow, ctx: &AppContext) {
    let ui_weak = ui.as_weak();
    let ctx_select = ctx.clone();
    ui.on_screen_select(move |address| {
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
    let hosts = ctx.ble.screen_hosts();
    let selected = ui.get_screen_selected().to_string();
    let selected_live = hosts.iter().any(|host| host.address == selected);
    if !selected.is_empty() && !selected_live {
        ui.set_screen_selected("".into());
    }
    let selected = if selected_live { selected } else { String::new() };

    let query = ui.get_screen_query().to_string();
    let rows: Vec<ScreenHostRow> = hosts
        .iter()
        .filter(|host| host_matches(&host.name, &host.address, host_soc(host), &query))
        .map(|host| ScreenHostRow {
            address: host.address.clone().into(),
            name: host.name.clone().into(),
            rssi: format!("{} dBm", host.rssi).into(),
            soc: host_soc_text(host).into(),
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
    ui.set_screen_hosts(ModelRc::new(VecModel::from(rows)));

    match hosts.iter().find(|host| host.address == selected) {
        Some(host) => apply_detail(ui, host),
        None => clear_detail(ui),
    }
}

pub fn ensure_listening(ui: &MainWindow, ctx: &AppContext) {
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
}

fn clear_detail(ui: &MainWindow) {
    ui.set_screen_has_realtime(false);
    ui.set_screen_has_settings(false);
    ui.set_screen_has_bind(false);
}

fn bind_cmd_text(cmd: u8) -> String {
    match cmd {
        1 => "绑定".into(),
        2 => "解绑".into(),
        other => format!("未知 {other}"),
    }
}

fn host_soc(host: &ScreenHostView) -> Option<u8> {
    host.realtime.map(|plain| Realtime::unpack(&plain).soc)
}

fn host_soc_text(host: &ScreenHostView) -> String {
    host_soc(host).map(|soc| format!("{soc}%")).unwrap_or_default()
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
        assert!(host_matches("DispHost", "AC:A7:04:22:2E:4A", Some(80), "disp"));
        assert!(host_matches("DispHost", "AC:A7:04:22:2E:4A", Some(80), "ac:a7"));
        assert!(host_matches("DispHost", "AC:A7:04:22:2E:4A", Some(80), "aca704"));
        assert!(host_matches("DispHost", "AC:A7:04:22:2E:4A", Some(80), "80%"));
        assert!(host_matches("AP300", "44:B1:76:B3:C4:E6", Some(12), "12"));
        assert!(!host_matches("DispHost", "AC:A7:04:22:2E:4A", Some(80), "ap300"));
    }
}

fn clock_text(timestamp: u32) -> String {
    chrono::DateTime::from_timestamp(i64::from(timestamp), 0)
        .map(|time| time.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "无效".into())
}
