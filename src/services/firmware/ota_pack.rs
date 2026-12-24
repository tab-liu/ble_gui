//! LE5010 / IOT 蓝牙升级包尾。
//!
//! 设备 `CalcCodeCrc32` 只检查最后一个 1024 字节块：去掉末尾 `0x1A` 后，
//! 再跳过 20 字节（CRC32 大端 4 字节 + 16 字节 `0xFF`）。这 20 字节必须落在最后一包里，
//! 否则 EOT 时设备回 XMODEM 取消字节 `0x18`。
//!
//! LE5010 在 CRC32 通过后还会找连续 32 个 `0x1B` 和后面 64 字节签名；验签失败同样回 `0x18`。

const XMODEM_BLOCK: usize = 1024;
const TRAILER_LEN: usize = 20;
const CRC32_LEN: usize = 4;
const TAIL_PAD: usize = 16;
const SIGN_MARK: [u8; 32] = [0x1B; 32];
const SIGN_LEN: usize = 64;

/// CRC-32/MPEG-2，按 4 字节一组、不足补 0，对齐 LE5010 `CalcCodeCrc32`。
pub fn crc32_mpeg2_le5010(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    let mut chunks = data.chunks_exact(4);
    for chunk in &mut chunks {
        crc = crc32_mpeg2_update(crc, chunk);
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut pad = [0u8; 4];
        pad[..rem.len()].copy_from_slice(rem);
        crc = crc32_mpeg2_update(crc, &pad);
    }
    crc
}

fn crc32_mpeg2_update(mut crc: u32, data: &[u8]) -> u32 {
    for &byte in data {
        crc ^= (byte as u32) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04C1_1DB7
            } else {
                crc << 1
            };
        }
    }
    crc
}

pub fn has_le5010_signature(data: &[u8]) -> bool {
    data.windows(SIGN_MARK.len())
        .position(|window| window == SIGN_MARK)
        .is_some_and(|at| at + SIGN_MARK.len() + SIGN_LEN <= data.len())
}

pub fn has_ota_crc32_trailer(data: &[u8]) -> bool {
    if data.len() < TRAILER_LEN {
        return false;
    }
    if data[data.len() - TAIL_PAD..] != [0xFF; TAIL_PAD] {
        return false;
    }
    let split = data.len() - TRAILER_LEN;
    let stored = u32::from_be_bytes(data[split..split + CRC32_LEN].try_into().unwrap_or([0; 4]));
    stored == crc32_mpeg2_le5010(&data[..split])
}

/// 按 `add_crc32.py` 把 20 字节尾放进最后一个 1K 块。
pub fn append_ota_crc32_trailer(data: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    let pos = out.len() % XMODEM_BLOCK;
    let remain = if pos == 0 {
        XMODEM_BLOCK
    } else {
        XMODEM_BLOCK - pos
    };
    if TRAILER_LEN > remain {
        out.extend(std::iter::repeat(0xFF).take(remain));
    }
    let crc = crc32_mpeg2_le5010(&out);
    out.extend_from_slice(&crc.to_be_bytes());
    out.extend_from_slice(&[0xFF; TAIL_PAD]);
    out
}

/// 固件信息栏用的尾包 / 验签说明。
pub fn le5010_crc_hint(data: &[u8]) -> &'static str {
    if has_ota_crc32_trailer(data) {
        "已包含"
    } else {
        "未包含，升级时自动补上"
    }
}

pub fn le5010_sign_hint(data: &[u8]) -> &'static str {
    if has_le5010_signature(data) {
        "已包含"
    } else {
        "缺少，无法升级"
    }
}

/// 确认签名后，缺尾包 CRC32 时自动补上。已带合法尾的文件保持原样。
pub fn prepare_le5010_image(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.is_empty() {
        return Err("固件文件为空".into());
    }
    if !has_le5010_signature(data) {
        return Err(
            "LE5010 升级包缺少验签尾（连续 32 字节 0x1B + 64 字节签名）。设备收完后验签失败会回取消字节 0x18"
                .into(),
        );
    }
    if has_ota_crc32_trailer(data) {
        Ok(data.to_vec())
    } else {
        Ok(append_ota_crc32_trailer(data))
    }
}

/// 模拟设备 EOT 时对最后一包做的 CRC32 检查。
#[cfg(test)]
pub fn le5010_last_packet_crc_ok(file: &[u8]) -> bool {
    if file.is_empty() {
        return false;
    }
    let packet_total = (file.len() + XMODEM_BLOCK - 1) / XMODEM_BLOCK;
    let mut crc_state_data = Vec::new();
    for packet_index in 0..packet_total {
        let mut block = [0x1Au8; XMODEM_BLOCK];
        let offset = packet_index * XMODEM_BLOCK;
        if offset < file.len() {
            let copy = (file.len() - offset).min(XMODEM_BLOCK);
            block[..copy].copy_from_slice(&file[offset..offset + copy]);
        }
        if packet_index + 1 != packet_total {
            crc_state_data.extend_from_slice(&block);
            continue;
        }
        let mut len = XMODEM_BLOCK;
        while len > 0 && block[len - 1] == 0x1A {
            len -= 1;
        }
        if len < TRAILER_LEN {
            return false;
        }
        len -= TRAILER_LEN;
        let stored = u32::from_be_bytes(block[len..len + 4].try_into().unwrap_or([0; 4]));
        crc_state_data.extend_from_slice(&block[..len]);
        return stored == crc32_mpeg2_le5010(&crc_state_data);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signed_payload(len: usize) -> Vec<u8> {
        let len = len.max(SIGN_MARK.len() + SIGN_LEN);
        let mut data = vec![0xA5u8; len];
        let mark_at = len - SIGN_MARK.len() - SIGN_LEN;
        data[mark_at..mark_at + SIGN_MARK.len()].copy_from_slice(&SIGN_MARK);
        data[mark_at + SIGN_MARK.len()..].fill(0x5A);
        data
    }

    #[test]
    fn trailer_fits_in_last_block_and_matches_device_check() {
        for len in [96usize, 100, 1004, 1005, 1024, 1025, 2048, 3000] {
            let packed = append_ota_crc32_trailer(&signed_payload(len));
            assert!(has_ota_crc32_trailer(&packed), "len={len}");
            assert!(
                le5010_last_packet_crc_ok(&packed),
                "device last-packet CRC failed for len={len} packed={}",
                packed.len()
            );
            let last_block_used = packed.len() % XMODEM_BLOCK;
            let last_block_used = if last_block_used == 0 {
                XMODEM_BLOCK
            } else {
                last_block_used
            };
            assert!(
                last_block_used >= TRAILER_LEN,
                "trailer split across blocks: len={len} packed={}",
                packed.len()
            );
        }
        assert!(!le5010_last_packet_crc_ok(&signed_payload(1500)));
    }

    #[test]
    fn prepare_keeps_existing_trailer_and_rejects_unsigned() {
        let signed = signed_payload(1500);
        let packed = prepare_le5010_image(&signed).unwrap();
        assert!(packed.len() > signed.len());
        let again = prepare_le5010_image(&packed).unwrap();
        assert_eq!(again, packed);

        let unsigned = vec![0x11u8; 1500];
        let err = prepare_le5010_image(&unsigned).unwrap_err();
        assert!(err.contains("验签尾"));
        assert_eq!(le5010_crc_hint(&signed), "未包含，升级时自动补上");
        assert_eq!(le5010_crc_hint(&packed), "已包含");
        assert_eq!(le5010_sign_hint(&signed), "已包含");
        assert_eq!(le5010_sign_hint(&unsigned), "缺少，无法升级");
    }

    #[test]
    fn official_esp_ota_crc32_sample_matches_when_present() {
        let path = r"D:\tools\ESP8685 IOT 10009.01.01发布示例\ESP8685 IOT 10009.01.01\程序文件\ESP8685_IOT_APP_25.0301.10009.01-01_20250715_OTA_CRC32.bin";
        let Ok(data) = std::fs::read(path) else {
            return;
        };
        assert!(has_ota_crc32_trailer(&data));
        assert!(le5010_last_packet_crc_ok(&data));
    }
}
