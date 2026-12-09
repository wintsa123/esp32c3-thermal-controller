//! OTA 相关纯逻辑：ESP-IDF app 镜像校验与一次性上传令牌。
//!
//! 镜像格式（ESP-IDF / esptool app image）：
//!
//! ```text
//! 0x00  u8   magic = 0xE9
//! 0x01  u8   segment_count
//! 0x02  u8   spi_mode
//! 0x03  u8   spi_speed / spi_size
//! 0x04  u32  entry_addr (LE)
//! 0x08  u8   wp_pin
//! 0x09  3×u8 spi_pin_drv
//! 0x0C  u16  chip_id
//! 0x0E  u8   min_chip_rev
//! 0x0F  u16  min_chip_rev_full
//! 0x10  16×u8 保留
//! 0x18  段：{ u32 load_addr, u32 data_len, data[], 4 字节对齐填充 } × segment_count
//!       u8   XOR 校验字节（初值 0xEF，覆盖起始到段数据末尾）
//!       填充到 16 字节对齐
//!       32×u8 SHA-256（覆盖起始到 SHA-256 之前）
//! ```

use crate::OTA_IMAGE_MAX_BYTES;
use heapless;
use sha2::{Digest, Sha256};

/// 上传令牌有效期（秒）。
pub const TOKEN_TTL_SECS: u64 = 300;
/// 镜像头长度。
const IMAGE_HEADER_LEN: usize = 24;
/// 段头长度。
const SEGMENT_HEADER_LEN: usize = 8;
/// SHA-256 长度。
const SHA256_LEN: usize = 32;
/// ESP-IDF 镜像 magic。
const IMAGE_MAGIC: u8 = 0xE9;
/// 校验字节初值。
const CHECKSUM_SEED: u8 = 0xEF;
/// ESP-IDF 允许的最大段数。
const MAX_SEGMENTS: u8 = 16;

/// 镜像校验错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageError {
    /// 长度不足以容纳头部+校验字节+SHA-256。
    TooShort,
    /// 超过 `OTA_IMAGE_MAX_BYTES`。
    TooLong,
    /// 首字节不是 0xE9。
    BadMagic,
    /// 段数为 0 或超过 16。
    BadSegmentCount,
    /// 段数据越出缓冲区。
    SegmentOverrun,
    /// XOR 校验字节不符。
    BadChecksum,
    /// 入口地址非法。
    BadEntry,
    /// SHA-256 不符。
    BadHash,
}

/// 校验通过的镜像信息。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageInfo {
    /// 段数。
    pub segment_count: u8,
    /// 入口地址。
    pub entry_addr: u32,
    /// 镜像规范长度（SHA-256 结束处）。
    pub length: u32,
}

/// 校验 ESP-IDF app 镜像：magic、段头/段越界、XOR 校验字节、16 字节对齐后的 SHA-256。
pub fn validate_image(bytes: &[u8]) -> Result<ImageInfo, ImageError> {
    if bytes.len() as u64 > OTA_IMAGE_MAX_BYTES as u64 {
        return Err(ImageError::TooLong);
    }
    if bytes.len() < IMAGE_HEADER_LEN + 1 + SHA256_LEN {
        return Err(ImageError::TooShort);
    }
    if bytes[0] != IMAGE_MAGIC {
        return Err(ImageError::BadMagic);
    }
    let segment_count = bytes[1];
    if segment_count == 0 || segment_count > MAX_SEGMENTS {
        return Err(ImageError::BadSegmentCount);
    }
    let entry_addr = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if entry_addr == 0 {
        return Err(ImageError::BadEntry);
    }

    let mut offset = IMAGE_HEADER_LEN;
    for _ in 0..segment_count {
        let Some(header) = bytes.get(offset..offset + SEGMENT_HEADER_LEN) else {
            return Err(ImageError::SegmentOverrun);
        };
        let data_len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as u64;
        let padded = (data_len + 3) & !3;
        let end = offset as u64 + SEGMENT_HEADER_LEN as u64 + padded;
        if end > bytes.len() as u64 {
            return Err(ImageError::SegmentOverrun);
        }
        offset = end as usize;
    }

    let Some(&stored_checksum) = bytes.get(offset) else {
        return Err(ImageError::TooShort);
    };
    let mut checksum = CHECKSUM_SEED;
    for byte in &bytes[..offset] {
        checksum ^= *byte;
    }
    if checksum != stored_checksum {
        return Err(ImageError::BadChecksum);
    }

    let hash_offset = (offset + 1 + 15) & !15;
    let hash_end = hash_offset as u64 + SHA256_LEN as u64;
    if hash_end > bytes.len() as u64 {
        return Err(ImageError::TooShort);
    }
    if hash_end > OTA_IMAGE_MAX_BYTES as u64 {
        return Err(ImageError::TooLong);
    }
    let mut hasher = Sha256::new();
    hasher.update(&bytes[..hash_offset]);
    let digest = hasher.finalize();
    let computed: &[u8] = digest.as_ref();
    if computed != &bytes[hash_offset..hash_offset + SHA256_LEN] {
        return Err(ImageError::BadHash);
    }

    Ok(ImageInfo {
        segment_count,
        entry_addr,
        length: hash_end as u32,
    })
}

/// 令牌错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenError {
    /// 尚未授权（不存在有效令牌）。
    NotAuthorized,
    /// 超过 5 分钟有效期。
    Expired,
    /// 已经成功使用过一次。
    AlreadyUsed,
    /// 令牌不符。
    Mismatch,
}

/// 一次性 OTA 上传令牌：明文 HTTP `Authorization: Bearer <token>`。
///
/// 契约中的字段为 `value/issues_at/used`；这里额外保留一个私有 `authorized` 标志，
/// 以便区分「未授权」与「授权值恰好全是 0」，不影响对外接口。
#[derive(Debug, Clone)]
pub struct UploadToken {
    value: [u8; 16],
    issued_at: u64,
    used: bool,
    authorized: bool,
}

impl Default for UploadToken {
    fn default() -> Self {
        Self::new()
    }
}

impl UploadToken {
    /// 未授权的空令牌。
    pub fn new() -> Self {
        Self {
            value: [0u8; 16],
            issued_at: 0,
            used: false,
            authorized: false,
        }
    }

    /// 用 16 字节随机数授权，`now_secs` 为当前时刻。
    pub fn authorize(&mut self, random: [u8; 16], now_secs: u64) {
        self.value = random;
        self.issued_at = now_secs;
        self.used = false;
        self.authorized = true;
    }

    /// 32 位小写十六进制字符串；未授权时返回空串。
    pub fn hex(&self) -> heapless::String<32> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out: heapless::String<32> = heapless::String::new();
        if !self.authorized {
            return out;
        }
        for byte in self.value {
            for nibble in [byte >> 4, byte & 0x0F] {
                let _ = out.push(HEX[nibble as usize] as char);
            }
        }
        out
    }

    /// 现在是否处于有效期且未被使用。
    pub fn is_active(&self, now_secs: u64) -> bool {
        self.authorized && !self.used && now_secs.saturating_sub(self.issued_at) < TOKEN_TTL_SECS
    }

    /// 核销令牌：有效期 5 分钟，只能成功使用一次。
    pub fn consume(&mut self, presented: &str, now_secs: u64) -> Result<(), TokenError> {
        if !self.authorized {
            return Err(TokenError::NotAuthorized);
        }
        if now_secs.saturating_sub(self.issued_at) >= TOKEN_TTL_SECS {
            return Err(TokenError::Expired);
        }
        if self.used {
            return Err(TokenError::AlreadyUsed);
        }
        if !self.matches(presented) {
            return Err(TokenError::Mismatch);
        }
        self.used = true;
        self.value = [0u8; 16];
        Ok(())
    }

    fn matches(&self, presented: &str) -> bool {
        let bytes = presented.as_bytes();
        if bytes.len() != 32 {
            return false;
        }
        let mut difference = 0u8;
        for (index, expected) in self.value.iter().enumerate() {
            let Some(high) = hex_value(bytes[index * 2]) else {
                return false;
            };
            let Some(low) = hex_value(bytes[index * 2 + 1]) else {
                return false;
            };
            difference |= *expected ^ ((high << 4) | low);
        }
        difference == 0
    }
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
