//! 磁吸屏广播帧，对齐 `ref/display` 与 `ref/comm/components/bt_adv`。
//!
//! 厂商数据（公司号 `0x0F06` 之后的 24 字节）：
//! 前缀 2 + 型号 2 + 类型 1 + nonce 2 + 密钥首字节 1 + AES-CTR 密文 16。
//! 屏幕只收 `0x80` 实时、`0x81` 设置、`0x85` 快速配对。密钥默认 `BluettiBluetooth`。

use aes::Aes128;
use cipher::{BlockCipherEncrypt, KeyInit};

pub const COMPANY_ID: u16 = 0x0F06;
pub const RECORD_REALTIME: u8 = 0x80;
pub const RECORD_SETTINGS: u8 = 0x81;
pub const RECORD_BIND: u8 = 0x85;
#[allow(dead_code)]
pub const BIND_CMD: u8 = 1;

/// 屏幕寄存器 12162：指定配对。固件取写入值的高字节，再 `(byte >> 2) & 3 == 1` 才是指定模式。
#[allow(dead_code)]
pub const REG_PAIR_MODE: u16 = 12162;
#[allow(dead_code)]
pub const PAIR_MODE_SPECIFIC: u16 = 0x0400;
#[allow(dead_code)]
pub const REG_SCREEN_PARAM: u16 = 21000;
#[allow(dead_code)]
pub const SCREEN_PARAM_WRITE_TYPE: u16 = 30002;
#[allow(dead_code)]
pub const DISPLAY_SLAVE_ID: u8 = 1;

const ADV_KEY: [u8; 16] = *b"BluettiBluetooth";

/// 前缀小端 `uint16`：bit15 连接，bit14/13 加密（0 无效 / 1 非加密 / 2 加密 / 3 预留），bit12~0 填 0。
const PREFIX_CONNECT: u16 = 0x8000;
const PREFIX_ENCRYPT_NONE: u16 = 1;
const PREFIX_ENCRYPT_AES: u16 = 2;

pub fn pack_prefix(connected: bool, encrypted: bool) -> u16 {
    let encrypt = if encrypted {
        PREFIX_ENCRYPT_AES
    } else {
        PREFIX_ENCRYPT_NONE
    };
    let mut prefix = encrypt << 13;
    if connected {
        prefix |= PREFIX_CONNECT;
    }
    prefix
}

pub fn prefix_connected(prefix: u16) -> bool {
    prefix & PREFIX_CONNECT != 0
}

pub fn prefix_encrypt(prefix: u16) -> u16 {
    (prefix >> 13) & 0x3
}

/// 小端 6 字节（广播地址的 addr[0] 在前）格式化成常见的 `AA:BB:CC:DD:EE:FF`。
pub fn format_mac(le: &[u8; 6]) -> String {
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        le[5], le[4], le[3], le[2], le[1], le[0]
    )
}

/// Windows `BluetoothAddress` 转成和 AP500 `ble_hs_id_copy_addr` 相同的顺序。
///
/// 界面上的 `AA:BB:CC:DD:EE:FF`，配对数据里从右侧开始：`FF EE DD CC BB AA`。
/// 磁吸屏用这个顺序和广播地址 `addr[0]` 比较（`ref/comm` `bt_adv.h`：先传右侧地址）。
#[allow(dead_code)]
pub fn mac_from_bluetooth_address(addr: u64) -> Option<[u8; 6]> {
    if addr == 0 {
        return None;
    }
    Some([
        addr as u8,
        (addr >> 8) as u8,
        (addr >> 16) as u8,
        (addr >> 24) as u8,
        (addr >> 32) as u8,
        (addr >> 40) as u8,
    ])
}

pub fn parse_payload_hex(text: &str) -> Result<[u8; 16], String> {
    let hex: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if hex.len() != 32 {
        return Err("需要 16 字节（32 个十六进制字符）".into());
    }
    let bytes = hex::decode(&hex).map_err(|_| "十六进制无效".to_string())?;
    let mut out = [0u8; 16];
    out.copy_from_slice(&bytes);
    Ok(out)
}

#[allow(dead_code)]
pub fn bind_plaintext(mac_le: &[u8; 6]) -> [u8; 16] {
    let mut plain = [0u8; 16];
    plain[0] = BIND_CMD;
    plain[1..7].copy_from_slice(mac_le);
    plain
}

/// 公司号之后的 24 字节。nonce 两个字节同时作为 AES-CTR 的计数器前两字节。
#[allow(dead_code)]
pub fn pack_mfg_data(record_type: u8, plain: &[u8; 16]) -> [u8; 24] {
    let nonce = rand::random::<u16>().to_be_bytes();
    pack_mfg_data_with_nonce(record_type, plain, nonce)
}

pub fn pack_mfg_data_with_nonce(record_type: u8, plain: &[u8; 16], nonce: [u8; 2]) -> [u8; 24] {
    let cipher = aes_ctr(&ADV_KEY, nonce, plain);
    let mut out = [0u8; 24];
    // ble_mfg_header_t：prefix、device_id、record_type、nonce、key_0，再加 16 字节密文。
    out[0..2].copy_from_slice(&pack_prefix(false, true).to_le_bytes());
    out[4] = record_type;
    out[5] = nonce[0];
    out[6] = nonce[1];
    out[7] = ADV_KEY[0];
    out[8..].copy_from_slice(&cipher);
    out
}

/// 连接配对：21000 上写类型 30002，后面是按字交换过的名称 / SN / 密钥 / MAC。
/// 屏幕 `change_to_modbus_data` 会把每两个字节再换回来。
#[allow(dead_code)]
pub fn connected_pair_registers(mac_le: &[u8; 6]) -> Vec<u16> {
    let mut raw = [0u8; 42];
    raw[20..36].copy_from_slice(&ADV_KEY);
    raw[36..42].copy_from_slice(mac_le);
    let mut wire = [0u8; 42];
    for i in (0..42).step_by(2) {
        wire[i] = raw[i + 1];
        wire[i + 1] = raw[i];
    }
    let mut regs = Vec::with_capacity(23);
    regs.push(SCREEN_PARAM_WRITE_TYPE);
    regs.push(0);
    for i in (0..42).step_by(2) {
        regs.push(u16::from_be_bytes([wire[i], wire[i + 1]]));
    }
    regs
}

/// 从一次厂商广播里解开一帧 `0x80`、`0x81` 或 `0x85`。
///
/// `company` 是协议栈拆出来的公司号。有的平台把 `06 0F` 留在 `data` 开头，两种都认。
/// 前缀不参与过滤。解析时看 bit15 连接、bit14/13 加密；bit12~0 忽略。
/// 类型须是实时、设置或快速配对，密钥首字节须是 `B`。
pub struct OpenedScreen {
    pub record: u8,
    pub plain: [u8; 16],
    pub host_connected: bool,
}

pub fn open_screen_mfg(company: u16, data: &[u8]) -> Option<OpenedScreen> {
    let payload = strip_company(company, data)?;
    if payload.len() < 24 {
        return None;
    }
    let payload = &payload[..24];
    let prefix = u16::from_le_bytes([payload[0], payload[1]]);
    let record = payload[4];
    if record != RECORD_REALTIME && record != RECORD_SETTINGS && record != RECORD_BIND {
        return None;
    }
    if payload[7] != ADV_KEY[0] {
        return None;
    }
    let nonce = [payload[5], payload[6]];
    let body: [u8; 16] = payload[8..24].try_into().ok()?;
    // bit14/13=1 为明文；2 为加密。0/3 以及旧设备乱填的前缀，仍按加密解开，避免把现网主机丢掉。
    let plain = if prefix_encrypt(prefix) == PREFIX_ENCRYPT_NONE {
        body
    } else {
        aes_ctr(&ADV_KEY, nonce, &body)
    };
    Some(OpenedScreen {
        record,
        plain,
        host_connected: prefix_connected(prefix),
    })
}

fn strip_company(company: u16, data: &[u8]) -> Option<&[u8]> {
    if data.len() >= 2 && u16::from_le_bytes([data[0], data[1]]) == COMPANY_ID {
        return Some(&data[2..]);
    }
    if company == COMPANY_ID {
        return Some(data);
    }
    None
}

fn aes_ctr(key: &[u8; 16], nonce: [u8; 2], plain: &[u8; 16]) -> [u8; 16] {
    let key = cipher::Key::<Aes128>::from(*key);
    let cipher = Aes128::new(&key);
    let mut iv = [0u8; 16];
    iv[0] = nonce[0];
    iv[1] = nonce[1];
    let mut block = cipher::Block::<Aes128>::from(iv);
    cipher.encrypt_block(&mut block);
    let stream: [u8; 16] = block.into();
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = plain[i] ^ stream[i];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_roundtrip_display_order() {
        let le = mac_from_bluetooth_address(0x00AA_BBCC_DDEE_FF).unwrap();
        assert_eq!(le, [0xFF, 0xEE, 0xDD, 0xCC, 0xBB, 0xAA]);
        assert_eq!(format_mac(&le), "AA:BB:CC:DD:EE:FF");
    }

    #[test]
    fn payload_hex_rejects_short_text() {
        assert!(parse_payload_hex("00 11").is_err());
        let bytes = parse_payload_hex("00112233445566778899aabbccddeeff").unwrap();
        assert_eq!(bytes[0], 0x00);
        assert_eq!(bytes[15], 0xff);
    }

    #[test]
    fn mfg_layout_and_ctr_roundtrip() {
        let plain = [0x11u8; 16];
        let nonce = [0xAB, 0xCD];
        let packed = pack_mfg_data_with_nonce(RECORD_REALTIME, &plain, nonce);
        assert_eq!(packed.len(), 24);
        assert_eq!(packed[0..2], pack_prefix(false, true).to_le_bytes());
        assert_eq!(pack_prefix(false, true), 0x4000);
        assert_eq!(pack_prefix(true, true), 0xC000);
        assert_eq!(prefix_encrypt(0x4000), 2);
        assert!(!prefix_connected(0x4000));
        assert!(prefix_connected(0xC000));
        assert_eq!(packed[4], RECORD_REALTIME);
        assert_eq!(packed[5], 0xAB);
        assert_eq!(packed[6], 0xCD);
        assert_eq!(packed[7], b'B');
        let recovered = aes_ctr(&ADV_KEY, nonce, packed[8..].try_into().unwrap());
        assert_eq!(recovered, plain);
        let opened = open_screen_mfg(COMPANY_ID, &packed).unwrap();
        assert_eq!(opened.record, RECORD_REALTIME);
        assert_eq!(opened.plain, plain);
        assert!(!opened.host_connected);
        let mut with_company = [0u8; 26];
        with_company[0..2].copy_from_slice(&COMPANY_ID.to_le_bytes());
        with_company[2..].copy_from_slice(&packed);
        assert_eq!(open_screen_mfg(0, &with_company).unwrap().plain, plain);

        let mut connected = packed;
        connected[0..2].copy_from_slice(&pack_prefix(true, true).to_le_bytes());
        assert!(
            open_screen_mfg(COMPANY_ID, &connected)
                .unwrap()
                .host_connected
        );

        let mut plain_frame = packed;
        plain_frame[0..2].copy_from_slice(&pack_prefix(false, false).to_le_bytes());
        plain_frame[8..].copy_from_slice(&plain);
        assert_eq!(
            open_screen_mfg(COMPANY_ID, &plain_frame).unwrap().plain,
            plain
        );

        let mut legacy = packed;
        legacy[0] = 0xF0;
        legacy[1] = 0x02;
        let opened = open_screen_mfg(COMPANY_ID, &legacy).unwrap();
        assert_eq!(opened.plain, plain);
        assert!(!opened.host_connected);

        let mut wrong_prefix = packed;
        wrong_prefix[0] = 0x11;
        wrong_prefix[1] = 0x00;
        let opened = open_screen_mfg(COMPANY_ID, &wrong_prefix).unwrap();
        assert_eq!(opened.plain, plain);
        assert!(!opened.host_connected);
    }

    #[test]
    fn bind_plaintext_puts_mac_after_cmd() {
        let mac = [1, 2, 3, 4, 5, 6];
        let plain = bind_plaintext(&mac);
        assert_eq!(plain[0], BIND_CMD);
        assert_eq!(&plain[1..7], &mac);
        assert_eq!(&plain[7..], &[0; 9]);
    }

    #[test]
    fn connected_pair_registers_restore_key_and_mac() {
        let mac = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66];
        let regs = connected_pair_registers(&mac);
        assert_eq!(regs.len(), 23);
        assert_eq!(regs[0], SCREEN_PARAM_WRITE_TYPE);
        assert_eq!(regs[1], 0);
        let mut wire = [0u8; 42];
        for (i, word) in regs[2..].iter().enumerate() {
            wire[i * 2] = (word >> 8) as u8;
            wire[i * 2 + 1] = *word as u8;
        }
        let mut raw = [0u8; 42];
        for i in (0..42).step_by(2) {
            raw[i] = wire[i + 1];
            raw[i + 1] = wire[i];
        }
        assert_eq!(&raw[20..36], &ADV_KEY);
        assert_eq!(&raw[36..42], &mac);
    }
}
