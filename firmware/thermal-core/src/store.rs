//! 持久化记录编解码（NVS 内的配置/设备名/凭据封装）。
//!
//! 记录格式：
//!
//! ```text
//! magic "TCFG" (4B) | version u8 | payload_len u16 LE | payload | crc32(payload) u32 LE
//! ```
//!
//! CRC-32 为 IEEE 802.3（反射多项式 0xEDB88320，初值 0xFFFFFFFF，末尾取反），
//! 与 ESP-IDF `esp_rom_crc32_le` 一致。长度或 CRC 不符一律返回 `None`，不 panic。

use alloc::vec::Vec;

/// 记录魔数。
pub const RECORD_MAGIC: [u8; 4] = *b"TCFG";
/// 记录版本。
pub const STORE_VERSION: u8 = 1;

/// 头部长度：magic(4) + version(1) + payload_len(2)。
const HEADER_LEN: usize = 7;
/// 尾部 CRC 长度。
const CRC_LEN: usize = 4;
/// 单个记录的载荷上限（长度字段为 u16）。
const MAX_PAYLOAD: usize = u16::MAX as usize;

/// 编码记录。载荷超过 65535 字节时返回空 `Vec`（调用方应视为写入失败）。
pub fn encode_record(payload: &[u8]) -> Vec<u8> {
    if payload.len() > MAX_PAYLOAD {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len() + CRC_LEN);
    out.extend_from_slice(&RECORD_MAGIC);
    out.push(STORE_VERSION);
    out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    out.extend_from_slice(payload);
    out.extend_from_slice(&crc32(payload).to_le_bytes());
    out
}

/// 解码记录，返回载荷切片；魔数/版本/长度/CRC 任一不符返回 `None`。
pub fn decode_record(buf: &[u8]) -> Option<&[u8]> {
    if buf.len() < HEADER_LEN + CRC_LEN {
        return None;
    }
    if buf[..4] != RECORD_MAGIC[..] {
        return None;
    }
    if buf[4] != STORE_VERSION {
        return None;
    }
    let payload_len = u16::from_le_bytes([buf[5], buf[6]]) as usize;
    if buf.len() != HEADER_LEN + payload_len + CRC_LEN {
        return None;
    }
    let payload = &buf[HEADER_LEN..HEADER_LEN + payload_len];
    let crc_offset = HEADER_LEN + payload_len;
    let stored = u32::from_le_bytes([
        buf[crc_offset],
        buf[crc_offset + 1],
        buf[crc_offset + 2],
        buf[crc_offset + 3],
    ]);
    if stored != crc32(payload) {
        return None;
    }
    Some(payload)
}

/// 增量 CRC-32（IEEE 802.3）：用于分段累计大记录的校验。
///
/// 算法与 [`crc32`] 完全相同，单测保证两者对同一份字节给出同一结果
/// （`crc32("123456789") == 0xCBF43926`）。运行记录逐页落盘时没有整段缓冲，
/// 因此需要按页推进的状态机。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crc32 {
    state: u32,
}

impl Crc32 {
    /// 新建（尚未输入任何字节）。
    pub const fn new() -> Self {
        Self { state: 0xFFFF_FFFF }
    }

    /// 追加大一段字节。
    pub fn update(&mut self, data: &[u8]) {
        let mut crc = self.state;
        for byte in data {
            crc ^= *byte as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
            }
        }
        self.state = crc;
    }

    /// 结束并返回值（与一次性 [`crc32`] 一致）。
    pub fn finalize(&self) -> u32 {
        !self.state
    }
}

impl Default for Crc32 {
    fn default() -> Self {
        Self::new()
    }
}

/// CRC-32（IEEE 802.3），与 ESP-IDF `crc32_le` 一致。
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = Crc32::new();
    crc.update(data);
    crc.finalize()
}
