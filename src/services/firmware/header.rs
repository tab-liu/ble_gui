//! 固件头识别。顺序：POWEROAK（8 位 / TI 16 位）→ ESP 镜像头 → LE5010。
//! 都不是时留下文件，由界面手动选类型。不再按文件大小判断 IOT。
//!
//! 类型枚举对齐 `ref/dev`：`DEVICE_IOT = 0`，不要用 Studio 显示表里的「IOT=4」。
//! LE5010 模块只在 `DEVICE_IOT` 时启动 XMODEM，因此识别结果的类型码也是 0，进度只走一段。

/// 拒绝过大文件，避免误把非固件拖进来。
pub const FIRMWARE_MAX_BYTES: u64 = 16 * 1024 * 1024;

const MAGIC: &[u8; 8] = b"POWEROAK";
const ESP_APP_DESC_MAGIC: u32 = 0xABCD_5432;

pub const TYPE_NAMES: &[&str] = &[
    "IOT",
    "ARM",
    "DSP",
    "BMS",
    "PACK BA",
    "PACK BCU",
    "PACK BMU",
    "PACK BMS",
    "PACK M1",
    "PACK Safety",
    "PACK HV",
    "HMI1",
    "HMI2",
    "RF",
    "DC HUB",
    "AC HUB",
    "DC-DC",
    "AT1 ARM",
    "Panel ARM",
    "Synlink",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderLayout {
    /// ESP 应用镜像，类型按 IOT。
    IotRaw,
    /// 普通 MCU：每字节紧密排列。
    Packed8,
    /// TI C2000：逻辑字节占一个 16-bit word，取低字节。
    TiWord16,
    /// 凌思 LE5010。下发类型仍是 IOT=0，进度只走蓝牙一段。
    Le5010,
    /// 没有可用的自动特征，等用户选类型。
    Unknown,
}

impl HeaderLayout {
    pub fn label(self) -> &'static str {
        match self {
            Self::IotRaw => "ESP 镜像",
            Self::Packed8 => "8 位布局",
            Self::TiWord16 => "TI 16 位 Word 布局",
            Self::Le5010 => "LE5010",
            Self::Unknown => "未识别",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirmwareInfo {
    pub layout: HeaderLayout,
    pub type_code: u8,
    pub version: u32,
    pub image_size: u32,
    pub crc32: u32,
    pub dev_model: String,
    /// IOT 整包时可能从 ESP app_desc 读到的版本字符串。
    pub esp_version: String,
    /// 版本字段在文件中的来源（偏移 / 结构体字段），供 UI 与日志对照。
    pub parse_source: String,
    /// 自动识别成功，或用户已手动选定类型。
    pub type_ready: bool,
}

impl FirmwareInfo {
    pub fn type_name(&self) -> String {
        if self.layout == HeaderLayout::Le5010 {
            return "LE5010".into();
        }
        if !self.type_ready {
            return "未选择".into();
        }
        format_software_name(self.type_code as u16, self.version)
    }

    pub fn version_text(&self) -> String {
        // ESP/IOT 整包的 app_desc.version 是 git describe，不是业务版本号，界面不展示。
        if self.layout == HeaderLayout::IotRaw {
            return "None".into();
        }
        if self.version == 0 {
            return "—".into();
        }
        format!("{} / 0x{:08X}", self.version, self.version)
    }
}

pub fn type_name(code: u8) -> String {
    TYPE_NAMES
        .get(code as usize)
        .map(|s| (*s).to_string())
        .unwrap_or_else(|| format!("未知({code})"))
}

/// 料号大于 4 位且末两位为 00：ARM / DSP 的 BOOT 版本。
pub fn is_boot_part_number(version: u32) -> bool {
    version >= 10_000 && version % 100 == 0
}

/// type≥1000 为协议里的 BOOT 类型；ARM=1 / DSP=2 再按末两位 00 判断。
pub fn software_is_boot(type_code: u16, version: u32) -> bool {
    if type_code >= 1000 {
        return true;
    }
    let base = software_base_type(type_code);
    (base == 1 || base == 2) && is_boot_part_number(version)
}

pub fn software_base_type(type_code: u16) -> u8 {
    let raw = if type_code >= 1000 {
        type_code - 1000
    } else {
        type_code
    };
    raw.min(255) as u8
}

pub fn format_software_name(type_code: u16, version: u32) -> String {
    let name = type_name(software_base_type(type_code));
    if software_is_boot(type_code, version) {
        format!("{name}-BOOT")
    } else {
        name
    }
}

/// 下发料号：末两位改为 99，设备按 version/100 匹配。
pub fn part_number_wire(version: u32) -> u32 {
    version / 100 * 100 + 99
}

/// 新料号 ≥ 1000000：前缀 `/10000` 为产品，末四位为版本。旧料号 `/100` + 末两位。
pub fn is_new_part_number(version: u32) -> bool {
    version >= 1_000_000
}

pub fn same_part_family(a: u32, b: u32) -> bool {
    if is_new_part_number(a) && is_new_part_number(b) {
        a / 10_000 == b / 10_000
    } else {
        a / 100 == b / 100
    }
}

pub fn part_revision(version: u32) -> u32 {
    if is_new_part_number(version) {
        version % 10_000
    } else {
        version % 100
    }
}

/// 设备 BLE/HTTP 开传前仍用 `/100` 找槽位。新料号末四位进位会改变 `/100`，
/// 此时改下发设备当前料号的 xx99，文件内容仍是新固件。
pub fn wire_version_for_device(requested: u32, device_version: u32) -> u32 {
    if requested / 100 == device_version / 100 {
        part_number_wire(requested)
    } else if same_part_family(requested, device_version) {
        part_number_wire(device_version)
    } else {
        part_number_wire(requested)
    }
}

/// 按开头字节分类。`data` 至少应覆盖头区（ESP 建议 ≥256 字节）。
/// 认不出时返回 [`HeaderLayout::Unknown`]，`type_ready` 为 false。
pub fn classify(file_size: u64, data: &[u8]) -> Result<FirmwareInfo, String> {
    if file_size == 0 {
        return Err("文件为空".into());
    }
    if file_size > FIRMWARE_MAX_BYTES {
        return Err(format!(
            "文件过大（{} 字节，上限 {} MB）",
            file_size,
            FIRMWARE_MAX_BYTES / (1024 * 1024)
        ));
    }
    if let Some(info) = parse_packed8(data) {
        return Ok(info);
    }
    if let Some(info) = parse_ti16(data) {
        return Ok(info);
    }
    if let Some(info) = parse_esp(data) {
        return Ok(info);
    }
    if let Some(info) = parse_le5010(data) {
        return Ok(info);
    }
    Ok(unrecognized())
}

fn unrecognized() -> FirmwareInfo {
    FirmwareInfo {
        layout: HeaderLayout::Unknown,
        type_code: 0,
        version: 0,
        image_size: 0,
        crc32: 0,
        dev_model: String::new(),
        esp_version: String::new(),
        parse_source: "没有 POWEROAK、ESP 镜像头或 LE5010 特征".into(),
        type_ready: false,
    }
}

fn parse_packed8(data: &[u8]) -> Option<FirmwareInfo> {
    if data.len() < 53 {
        return None;
    }
    if &data[0..8] != MAGIC {
        return None;
    }
    let image_size = u32::from_le_bytes(data[25..29].try_into().ok()?);
    if image_size == 0 {
        return None;
    }
    Some(FirmwareInfo {
        layout: HeaderLayout::Packed8,
        type_code: data[8],
        version: u32::from_le_bytes(data[21..25].try_into().ok()?),
        image_size,
        crc32: u32::from_le_bytes(data[29..33].try_into().ok()?),
        dev_model: ascii_trim(&data[9..21]),
        esp_version: String::new(),
        parse_source: "POWEROAK 8 位头 · Version u32 @ 偏移 21 (0x15)".into(),
        type_ready: true,
    })
}

fn parse_ti16(data: &[u8]) -> Option<FirmwareInfo> {
    if data.len() < 0x38 {
        return None;
    }
    let mut magic = [0u8; 8];
    for i in 0..8 {
        magic[i] = u16::from_le_bytes(data[i * 2..i * 2 + 2].try_into().ok()?) as u8;
    }
    if &magic != MAGIC {
        return None;
    }
    let type_code = u16::from_le_bytes(data[0x10..0x12].try_into().ok()?) as u8;
    let mut model_raw = [0u8; 12];
    for i in 0..12 {
        let off = 0x12 + i * 2;
        model_raw[i] = u16::from_le_bytes(data[off..off + 2].try_into().ok()?) as u8;
    }
    let version = u16le(data, 0x2C)? as u32 | ((u16le(data, 0x2E)? as u32) << 16);
    let image_size = u16le(data, 0x30)? as u32 | ((u16le(data, 0x32)? as u32) << 16);
    let crc32 = u16le(data, 0x34)? as u32 | ((u16le(data, 0x36)? as u32) << 16);
    if image_size == 0 {
        return None;
    }
    Some(FirmwareInfo {
        layout: HeaderLayout::TiWord16,
        type_code,
        version,
        image_size,
        crc32,
        dev_model: ascii_trim(&model_raw),
        esp_version: String::new(),
        parse_source: "POWEROAK TI 16 位头 · Version @ 0x2C".into(),
        type_ready: true,
    })
}

fn u16le(data: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        data.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn ascii_trim(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|&b| b == 0 || b == 0xFF)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_string()
}

/// ESP-IDF 镜像头首字节。
const ESP_IMAGE_MAGIC: u8 = 0xE9;
/// ESP-IDF：`esp_image_header_t`(24) + 首段 `esp_image_segment_header_t`(8) 之后是 `esp_app_desc_t`。
const ESP_APP_DESC_STD_OFF: usize = 32;

/// LE5010 RAM 在地址 0，大小 48KB；应用 Flash 在 `0x18000000`，共 512KB。
const LE5010_RAM_END: u32 = 0xC000;
const LE5010_FLASH_BASE: u32 = 0x1800_0000;
const LE5010_FLASH_END: u32 = 0x1808_0000;
const LE5010_MARKER: &[u8] = b"LS5010_module";
const APP_DESC_VERSION_OFF: usize = 16;
const APP_DESC_VERSION_LEN: usize = 32;
const APP_DESC_PROJECT_OFF: usize = 48;
const APP_DESC_PROJECT_LEN: usize = 32;
const APP_DESC_IDF_OFF: usize = 112;
const APP_DESC_IDF_LEN: usize = 32;

struct EspAppDesc {
    version: String,
    project_name: String,
    source: String,
}

fn parse_esp(data: &[u8]) -> Option<FirmwareInfo> {
    find_esp_app(data)?;
    let extracted = extract_esp_app_desc(data);
    Some(FirmwareInfo {
        layout: HeaderLayout::IotRaw,
        type_code: 0,
        version: 0,
        image_size: 0,
        crc32: 0,
        dev_model: extracted.project_name,
        esp_version: extracted.version,
        parse_source: extracted.source,
        type_ready: true,
    })
}

/// 标准 `app.bin` 在偏移 0；带 bootloader 的整片镜像则在后面某处。
fn find_esp_app(data: &[u8]) -> Option<usize> {
    if esp_app_at(data, 0) {
        return Some(0);
    }
    find_u32_le(data, ESP_APP_DESC_MAGIC)
        .into_iter()
        .find(|hit| *hit >= ESP_APP_DESC_STD_OFF && esp_app_at(data, hit - ESP_APP_DESC_STD_OFF))
}

fn esp_app_at(data: &[u8], off: usize) -> bool {
    if data.get(off).copied() != Some(ESP_IMAGE_MAGIC) {
        return false;
    }
    let seg = data.get(off + 1).copied().unwrap_or(0);
    if !(1..=16).contains(&seg) {
        return false;
    }
    let magic_off = off + ESP_APP_DESC_STD_OFF;
    data.get(magic_off..magic_off + 4)
        .is_some_and(|bytes| bytes == ESP_APP_DESC_MAGIC.to_le_bytes())
}

fn parse_le5010(data: &[u8]) -> Option<FirmwareInfo> {
    let vector = le5010_vector(data);
    let marker = find_bytes(data, LE5010_MARKER);
    if vector.is_none() && marker.is_none() {
        return None;
    }
    let version = marker.map(|off| le5010_version(data, off)).unwrap_or(0);
    let parse_source = match (vector, marker) {
        (Some((sp, reset)), Some(off)) => {
            format!("LE5010 向量表 SP=0x{sp:08X} RESET=0x{reset:08X}，LS5010_module @ 0x{off:X}")
        }
        (Some((sp, reset)), None) => {
            format!("LE5010 向量表 SP=0x{sp:08X} RESET=0x{reset:08X}")
        }
        (None, Some(off)) => format!("LS5010_module @ 0x{off:X}"),
        (None, None) => String::new(),
    };
    Some(FirmwareInfo {
        layout: HeaderLayout::Le5010,
        type_code: 0,
        version,
        image_size: 0,
        crc32: 0,
        dev_model: "LS5010".into(),
        esp_version: String::new(),
        parse_source,
        type_ready: true,
    })
}

fn le5010_vector(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 8 {
        return None;
    }
    let sp = u32::from_le_bytes(data[0..4].try_into().ok()?);
    let reset = u32::from_le_bytes(data[4..8].try_into().ok()?);
    if !(0x100..LE5010_RAM_END).contains(&sp) || sp % 8 != 0 {
        return None;
    }
    if reset & 1 != 1 {
        return None;
    }
    let addr = reset & !1;
    if !(LE5010_FLASH_BASE..LE5010_FLASH_END).contains(&addr) {
        return None;
    }
    Some((sp, reset))
}

/// `soft_info_t`：20 字节芯片名后紧跟小端版本号。
fn le5010_version(data: &[u8], marker_at: usize) -> u32 {
    let off = marker_at + 20;
    let Some(bytes) = data.get(off..off + 4) else {
        return 0;
    };
    let version = u32::from_le_bytes(bytes.try_into().unwrap_or([0; 4]));
    if (10_000..1_000_000_000).contains(&version) {
        version
    } else {
        0
    }
}

fn extract_esp_app_desc(data: &[u8]) -> EspAppDesc {
    let hits = find_u32_le(data, ESP_APP_DESC_MAGIC);
    if hits.is_empty() {
        log::debug!(
            target: "ble_gui::firmware",
            "未找到 ESP app_desc magic 0x{ESP_APP_DESC_MAGIC:08X}，IOT 版本留空（仅按文件大小分类）"
        );
        return EspAppDesc {
            version: String::new(),
            project_name: String::new(),
            source: "未找到 ESP app_desc (0xABCD5432)".into(),
        };
    }
    let listed = hits
        .iter()
        .take(8)
        .map(|o| format!("0x{o:X}"))
        .collect::<Vec<_>>()
        .join(", ");
    log::debug!(
        target: "ble_gui::firmware",
        "ESP app_desc magic 0x{ESP_APP_DESC_MAGIC:08X} 共 {} 处：{listed}{}",
        hits.len(),
        if hits.len() > 8 { " …" } else { "" }
    );

    let desc_off = if hits.contains(&ESP_APP_DESC_STD_OFF) {
        ESP_APP_DESC_STD_OFF
    } else {
        hits[0]
    };
    if desc_off != ESP_APP_DESC_STD_OFF {
        log::debug!(
            target: "ble_gui::firmware",
            "标准 app.bin 位置 0x{ESP_APP_DESC_STD_OFF:X} 无 magic，改用第一处 0x{desc_off:X}（可能是带 bootloader 的整片镜像）"
        );
    }

    let version_off = desc_off + APP_DESC_VERSION_OFF;
    let project_off = desc_off + APP_DESC_PROJECT_OFF;
    let idf_off = desc_off + APP_DESC_IDF_OFF;
    let version_raw = slice_len(data, version_off, APP_DESC_VERSION_LEN);
    let project_raw = slice_len(data, project_off, APP_DESC_PROJECT_LEN);
    let idf_raw = slice_len(data, idf_off, APP_DESC_IDF_LEN);
    let version = ascii_trim(version_raw);
    let project_name = ascii_trim(project_raw);
    let idf_ver = ascii_trim(idf_raw);

    log::debug!(
        target: "ble_gui::firmware",
        "使用 esp_app_desc_t @ 文件偏移 0x{desc_off:X}（{desc_off}）"
    );
    log::debug!(
        target: "ble_gui::firmware",
        "  version[32]      @ 0x{version_off:X} = {:?}  hex[{}]",
        version,
        hex_bytes(version_raw)
    );
    log::debug!(
        target: "ble_gui::firmware",
        "  project_name[32] @ 0x{project_off:X} = {:?}  hex[{}]",
        project_name,
        hex_bytes(project_raw)
    );
    log::debug!(
        target: "ble_gui::firmware",
        "  idf_ver[32]      @ 0x{idf_off:X} = {:?}",
        idf_ver
    );

    EspAppDesc {
        source: format!(
            "ESP app_desc.version[32] @ 0x{version_off:X}（desc @ 0x{desc_off:X}，magic=0xABCD5432）"
        ),
        version,
        project_name,
    }
}

fn slice_len(data: &[u8], offset: usize, len: usize) -> &[u8] {
    let end = (offset + len).min(data.len());
    if offset >= data.len() {
        &[]
    } else {
        &data[offset..end]
    }
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn find_u32_le(data: &[u8], value: u32) -> Vec<usize> {
    let needle = value.to_le_bytes();
    find_all(data, &needle)
}

fn find_bytes(data: &[u8], needle: &[u8]) -> Option<usize> {
    data.windows(needle.len()).position(|w| w == needle)
}

fn find_all(data: &[u8], needle: &[u8]) -> Vec<usize> {
    if needle.is_empty() || data.len() < needle.len() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    let mut start = 0;
    while start + needle.len() <= data.len() {
        if let Some(rel) = data[start..]
            .windows(needle.len())
            .position(|w| w == needle)
        {
            let abs = start + rel;
            hits.push(abs);
            start = abs + 1;
        } else {
            break;
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packed8_sample() -> Vec<u8> {
        let mut data = vec![0u8; 64];
        data[0..8].copy_from_slice(MAGIC);
        data[8] = 1; // ARM
        let mut model = [b' '; 12];
        model[..5].copy_from_slice(b"AC180");
        data[9..21].copy_from_slice(&model);
        data[21..25].copy_from_slice(&100650103u32.to_le_bytes());
        data[25..29].copy_from_slice(&4096u32.to_le_bytes());
        data[29..33].copy_from_slice(&0xAABBCCDDu32.to_le_bytes());
        data
    }

    fn ti16_sample() -> Vec<u8> {
        let mut data = vec![0u8; 96];
        for (i, b) in MAGIC.iter().enumerate() {
            data[i * 2] = *b;
            data[i * 2 + 1] = 0;
        }
        data[0x10] = 2; // DSP
        data[0x11] = 0;
        let model = b"INV-DSP";
        for (i, b) in model.iter().enumerate() {
            data[0x12 + i * 2] = *b;
        }
        let ver = 802616u32;
        data[0x2C..0x2E].copy_from_slice(&(ver as u16).to_le_bytes());
        data[0x2E..0x30].copy_from_slice(&((ver >> 16) as u16).to_le_bytes());
        data[0x30..0x32].copy_from_slice(&2048u16.to_le_bytes());
        data[0x32..0x34].copy_from_slice(&0u16.to_le_bytes());
        data[0x34..0x36].copy_from_slice(&0x7788u16.to_le_bytes());
        data[0x36..0x38].copy_from_slice(&0x5566u16.to_le_bytes());
        data
    }

    #[test]
    fn packed8_magic_parsed() {
        let info = classify(64, &packed8_sample()).unwrap();
        assert_eq!(info.layout, HeaderLayout::Packed8);
        assert_eq!(info.type_code, 1);
        assert_eq!(info.type_name(), "ARM");
        assert_eq!(info.version, 100650103);
        assert!(info.dev_model.starts_with("AC180"));
    }

    #[test]
    fn ti16_used_when_packed8_fails() {
        let data = ti16_sample();
        assert!(parse_packed8(&data).is_none());
        let info = classify(96, &data).unwrap();
        assert_eq!(info.layout, HeaderLayout::TiWord16);
        assert_eq!(info.type_code, 2);
        assert_eq!(info.version, 802616);
        assert_eq!(info.image_size, 2048);
    }

    #[test]
    fn large_file_still_parses_poweroak() {
        let data = packed8_sample();
        let info = classify(2 * 1024 * 1024, &data).unwrap();
        assert_eq!(info.layout, HeaderLayout::Packed8);
        assert_eq!(info.type_code, 1);
        assert_eq!(info.type_name(), "ARM");
        assert!(info.type_ready);
    }

    #[test]
    fn small_garbage_needs_manual_type() {
        let data = vec![0u8; 64];
        let info = classify(64, &data).unwrap();
        assert_eq!(info.layout, HeaderLayout::Unknown);
        assert!(!info.type_ready);
        assert_eq!(info.type_name(), "未选择");
    }

    #[test]
    fn esp_app_any_size_is_iot() {
        let mut data = vec![0u8; 256];
        data[0] = ESP_IMAGE_MAGIC;
        data[1] = 3;
        data[32..36].copy_from_slice(&ESP_APP_DESC_MAGIC.to_le_bytes());
        let info = classify(100 * 1024, &data).unwrap();
        assert_eq!(info.layout, HeaderLayout::IotRaw);
        assert_eq!(info.type_code, 0);
        assert_eq!(info.type_name(), "IOT");
        assert!(info.type_ready);
    }

    #[test]
    fn app_desc_without_image_magic_is_not_esp() {
        let mut data = vec![0u8; 256];
        data[32..36].copy_from_slice(&ESP_APP_DESC_MAGIC.to_le_bytes());
        let info = classify(256, &data).unwrap();
        assert_eq!(info.layout, HeaderLayout::Unknown);
    }

    #[test]
    fn le5010_vector_is_single_stage_iot_type() {
        let mut data = vec![0u8; 64];
        data[0..4].copy_from_slice(&0x0000_B000u32.to_le_bytes());
        data[4..8].copy_from_slice(&0x1803_5101u32.to_le_bytes());
        let info = classify(100 * 1024, &data).unwrap();
        assert_eq!(info.layout, HeaderLayout::Le5010);
        assert_eq!(info.type_code, 0);
        assert_eq!(info.type_name(), "LE5010");
        assert!(info.type_ready);
    }

    #[test]
    fn le5010_marker_reads_version() {
        let mut data = vec![0u8; 512];
        let off = 0x40;
        data[off..off + LE5010_MARKER.len()].copy_from_slice(LE5010_MARKER);
        data[off + 20..off + 24].copy_from_slice(&904602u32.to_le_bytes());
        let info = classify(100 * 1024, &data).unwrap();
        assert_eq!(info.layout, HeaderLayout::Le5010);
        assert_eq!(info.version, 904602);
        assert_eq!(info.type_code, 0);
    }

    #[test]
    fn stm32_style_vector_is_not_le5010() {
        let mut data = vec![0u8; 64];
        data[0..4].copy_from_slice(&0x2002_0000u32.to_le_bytes());
        data[4..8].copy_from_slice(&0x0800_0101u32.to_le_bytes());
        let info = classify(64, &data).unwrap();
        assert_eq!(info.layout, HeaderLayout::Unknown);
    }

    #[test]
    fn packed8_and_ti16_magic_do_not_collide() {
        assert!(parse_ti16(&packed8_sample()).is_none());
        assert!(parse_packed8(&ti16_sample()).is_none());
    }

    #[test]
    fn boot_part_number_uses_last_two_zeros() {
        assert!(!is_boot_part_number(1100));
        assert!(!is_boot_part_number(100650103));
        assert!(is_boot_part_number(100650100));
        assert_eq!(format_software_name(1, 100650100), "ARM-BOOT");
        assert_eq!(format_software_name(1, 100650103), "ARM");
        assert_eq!(format_software_name(2, 802600), "DSP-BOOT");
        assert_eq!(format_software_name(1001, 100650103), "ARM-BOOT");
        assert_eq!(part_number_wire(100650103), 100650199);
        assert_eq!(part_number_wire(100650100), 100650199);
        assert!(same_part_family(100620205, 100620311));
        assert!(!same_part_family(100620205, 100630311));
        assert_eq!(part_revision(100620205), 205);
        assert_eq!(part_revision(100620311), 311);
        assert_eq!(part_revision(802616), 16);
        assert_eq!(wire_version_for_device(100620311, 100620205), 100620299);
        assert_eq!(wire_version_for_device(100620399, 100620205), 100620299);
        assert_eq!(wire_version_for_device(100650109, 100650108), 100650199);
    }

    #[test]
    fn iot_reads_esp_app_desc_version_at_offset_32() {
        let mut data = vec![0u8; 256];
        data[0] = ESP_IMAGE_MAGIC;
        data[1] = 3;
        data[32..36].copy_from_slice(&ESP_APP_DESC_MAGIC.to_le_bytes());
        let ver = b"ap200-v100600106-ap300-8026-tes";
        data[48..48 + ver.len()].copy_from_slice(ver);
        let proj = b"ap200-iot";
        data[80..80 + proj.len()].copy_from_slice(proj);
        let info = classify(100 * 1024, &data).unwrap();
        assert_eq!(info.esp_version, "ap200-v100600106-ap300-8026-tes");
        assert_eq!(info.version_text(), "None");
        assert_eq!(info.dev_model, "ap200-iot");
        assert!(info.parse_source.contains("0x30"));
        assert!(info.parse_source.contains("app_desc.version"));
    }
}
