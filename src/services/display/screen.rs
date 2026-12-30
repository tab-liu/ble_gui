//! 磁吸屏 0x80 / 0x81 的 16 字节明文。布局与 `ref/dev` `ble_lcd_*` 以及
//! `ref/display` `magnetic_screen_adv_80_t` / `magnetic_screen_adv_81_t` 一致，小端。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Realtime {
    pub soc: u8,
    pub charge_minutes: u16,
    pub energy_line: u16,
    pub input_power: u16,
    pub output_power: u16,
    pub status: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub timestamp: u32,
    pub work_mode: u8,
    pub money: u32,
    pub outage_count: u8,
    pub display_config: u8,
    pub work_config: u16,
    pub icons: u8,
}

impl Default for Realtime {
    fn default() -> Self {
        Self {
            soc: 0,
            charge_minutes: 0,
            energy_line: 0,
            input_power: 0,
            output_power: 0,
            status: 0,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            timestamp: 0,
            work_mode: 0,
            money: 0,
            outage_count: 0,
            display_config: 0,
            work_config: 0,
            icons: 0,
        }
    }
}

impl Realtime {
    pub fn from_ui(
        soc: i32,
        minutes: i32,
        energy: i32,
        input: i32,
        output: i32,
        status: i32,
    ) -> Self {
        Self {
            soc: clamp_u8(soc, 100),
            charge_minutes: clamp_u16(minutes),
            energy_line: clamp_u16(energy),
            input_power: clamp_u16_max(input, 9999),
            output_power: clamp_u16_max(output, 9999),
            status: clamp_u8(status, 255),
        }
    }

    pub fn unpack(plain: &[u8; 16]) -> Self {
        Self {
            soc: plain[0],
            charge_minutes: u16::from_le_bytes([plain[1], plain[2]]),
            energy_line: u16::from_le_bytes([plain[3], plain[4]]),
            input_power: u16::from_le_bytes([plain[5], plain[6]]),
            output_power: u16::from_le_bytes([plain[7], plain[8]]),
            status: plain[9],
        }
    }

    pub fn pack(self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0] = self.soc;
        out[1..3].copy_from_slice(&self.charge_minutes.to_le_bytes());
        out[3..5].copy_from_slice(&self.energy_line.to_le_bytes());
        out[5..7].copy_from_slice(&self.input_power.to_le_bytes());
        out[7..9].copy_from_slice(&self.output_power.to_le_bytes());
        out[9] = self.status;
        out
    }
}

impl Settings {
    pub fn unpack(plain: &[u8; 16]) -> Self {
        Self {
            timestamp: u32::from_le_bytes([plain[0], plain[1], plain[2], plain[3]]),
            work_mode: plain[4],
            money: u32::from_le_bytes([plain[5], plain[6], plain[7], plain[8]]),
            outage_count: plain[9],
            display_config: plain[10],
            work_config: u16::from_le_bytes([plain[11], plain[12]]),
            icons: plain[13],
        }
    }

    pub fn pack(self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&self.timestamp.to_le_bytes());
        out[4] = self.work_mode;
        out[5..9].copy_from_slice(&self.money.to_le_bytes());
        out[9] = self.outage_count;
        out[10] = self.display_config;
        out[11..13].copy_from_slice(&self.work_config.to_le_bytes());
        out[13] = self.icons;
        out
    }
}

/// 把本地时钟的年月日时分秒原样写成时间戳。磁吸屏用 `localtime` 显示，时区是 UTC，
/// 所以这里按这组数字本身编码，屏幕上看到的就是电脑本地时间。
pub fn unix_timestamp(
    year: i32,
    month: i32,
    day: i32,
    hour: i32,
    minute: i32,
    second: i32,
) -> Result<u32, String> {
    let date = chrono::NaiveDate::from_ymd_opt(year, month as u32, day as u32)
        .ok_or_else(|| "日期无效".to_string())?;
    let time = chrono::NaiveTime::from_hms_opt(hour as u32, minute as u32, second as u32)
        .ok_or_else(|| "时间无效".to_string())?;
    let stamp = date.and_time(time).and_utc().timestamp();
    u32::try_from(stamp).map_err(|_| "时间超出范围".to_string())
}

fn clamp_u16(value: i32) -> u16 {
    value.clamp(0, i32::from(u16::MAX)) as u16
}

fn clamp_u16_max(value: i32, max: i32) -> u16 {
    value.clamp(0, max) as u16
}

fn clamp_u8(value: i32, max: i32) -> u8 {
    value.clamp(0, max) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn realtime_layout_matches_screen_struct() {
        let packed = Realtime {
            soc: 80,
            charge_minutes: 15,
            energy_line: 0x0300,
            input_power: 100,
            output_power: 50,
            status: 21,
        }
        .pack();
        assert_eq!(packed[0], 80);
        assert_eq!(&packed[1..3], &15u16.to_le_bytes());
        assert_eq!(&packed[3..5], &0x0300u16.to_le_bytes());
        assert_eq!(&packed[5..7], &100u16.to_le_bytes());
        assert_eq!(&packed[7..9], &50u16.to_le_bytes());
        assert_eq!(packed[9], 21);
        assert_eq!(&packed[10..], &[0; 6]);
        assert_eq!(
            Realtime::unpack(&packed),
            Realtime {
                soc: 80,
                charge_minutes: 15,
                energy_line: 0x0300,
                input_power: 100,
                output_power: 50,
                status: 21,
            }
        );
    }

    #[test]
    fn settings_layout_puts_icons_at_byte_13() {
        let packed = Settings {
            timestamp: 1_704_067_200,
            work_mode: 4,
            money: 1234,
            outage_count: 3,
            display_config: 21,
            work_config: 441,
            icons: 73,
        }
        .pack();
        assert_eq!(&packed[0..4], &1_704_067_200u32.to_le_bytes());
        assert_eq!(packed[4], 4);
        assert_eq!(&packed[5..9], &1234u32.to_le_bytes());
        assert_eq!(packed[9], 3);
        assert_eq!(packed[10], 21);
        assert_eq!(&packed[11..13], &441u16.to_le_bytes());
        assert_eq!(packed[13], 73);
        assert_eq!(&packed[14..], &[0, 0]);
    }

    #[test]
    fn unix_timestamp_rejects_missing_day() {
        assert!(unix_timestamp(2026, 2, 31, 0, 0, 0).is_err());
        assert_eq!(unix_timestamp(2024, 1, 1, 0, 0, 0).unwrap(), 1_704_067_200);
    }
}
