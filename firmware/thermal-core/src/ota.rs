//! OTA 相关纯逻辑：ESP-IDF app 镜像校验与一次性上传令牌。
//!
//! # 镜像格式（对齐 ESP-IDF 6.0.2 `esp_image_format.c`）
//!
//! ```text
//! 0x00  24 字节镜像头（不入校验和，只入 SHA-256）
//!         0x00 u8  magic = 0xE9
//!         0x01 u8  segment_count (1..=16)
//!         0x02 u8  spi_mode
//!         0x03 u8  spi_speed / spi_size
//!         0x04 u32 entry_addr (LE)
//!         0x08 .. 其余（wp_pin / spi_pin_drv / chip_id / min_chip_rev / 保留）
//! 0x18  段 × segment_count：8 字节段头（load_addr u32、data_len u32，不入校验和）
//!                           + data_len 字节数据（入校验和）
//! unpadded = 24 + Σ(8 + data_len)
//! aligned  = (unpadded + 1 + 15) & ~15
//!          [unpadded, aligned-1) 为 0x00 对齐填充（只入 SHA-256）
//! 校验字节在 aligned-1：checksum = 0xEF ^ 所有段数据字节的异或
//! SHA-256 覆盖 [0, aligned)，与紧随其后的 32 字节摘要比较（hash_appended）
//! 规范长度 length = aligned + 32
//! ```
//!
//! 关键点（旧实现曾在此出错并被真实镜像拒绝）：**镜像头与段头不参与校验和**，
//! 且**校验字节位于 16 字节对齐块的最后一个字节**，不是紧接段数据的那一字节。

use crate::OTA_IMAGE_MAX_BYTES;
use core::fmt;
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
/// 校验字节初值（`ESP_ROM_CHECKSUM_INITIAL`）。
const CHECKSUM_SEED: u8 = 0xEF;
/// ESP-IDF 允许的最大段数。
const MAX_SEGMENTS: u8 = 16;

/// 镜像校验错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageError {
    /// 长度不足：连镜像头 / 校验字节 / SHA-256 都放不下。
    TooShort,
    /// 超过允许的最大长度。
    TooLong,
    /// 首字节不是 0xE9。
    BadMagic,
    /// 段数为 0 或超过 16。
    BadSegmentCount,
    /// 段数据越出缓冲区。
    SegmentOverrun,
    /// XOR 校验字节不符。
    BadChecksum,
    /// 入口地址为 0。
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
    /// 镜像规范长度（含尾部 SHA-256）。
    pub length: u32,
}

/// 向上对齐到 16 字节。
fn align_up_16(value: u64) -> u64 {
    (value + 15) & !15
}

/// 校验 ESP-IDF app 镜像（整包形式）。
pub fn validate_image(bytes: &[u8]) -> Result<ImageInfo, ImageError> {
    if bytes.len() as u64 > OTA_IMAGE_MAX_BYTES as u64 {
        return Err(ImageError::TooLong);
    }
    if bytes.len() < IMAGE_HEADER_LEN {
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

    // 逐段推进：段头 8 字节不入校验和，段数据字节入校验和。
    let mut offset = IMAGE_HEADER_LEN;
    let mut checksum = CHECKSUM_SEED;
    for _ in 0..segment_count {
        let Some(header) = bytes.get(offset..offset + SEGMENT_HEADER_LEN) else {
            return Err(ImageError::SegmentOverrun);
        };
        let data_len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as u64;
        let data_end = offset as u64 + SEGMENT_HEADER_LEN as u64 + data_len;
        if data_end > bytes.len() as u64 {
            return Err(ImageError::SegmentOverrun);
        }
        for byte in &bytes[offset + SEGMENT_HEADER_LEN..data_end as usize] {
            checksum ^= *byte;
        }
        offset = data_end as usize;
    }

    let unpadded = offset as u64;
    let aligned = align_up_16(unpadded + 1);
    let checksum_offset = aligned - 1;
    if checksum_offset >= bytes.len() as u64 {
        return Err(ImageError::TooShort);
    }
    if bytes[checksum_offset as usize] != checksum {
        return Err(ImageError::BadChecksum);
    }
    let hash_end = aligned + SHA256_LEN as u64;
    if hash_end > bytes.len() as u64 {
        return Err(ImageError::TooShort);
    }
    let mut hasher = Sha256::new();
    hasher.update(&bytes[..aligned as usize]);
    let digest = hasher.finalize();
    let computed: &[u8] = digest.as_ref();
    if computed != &bytes[aligned as usize..hash_end as usize] {
        return Err(ImageError::BadHash);
    }

    Ok(ImageInfo {
        segment_count,
        entry_addr,
        length: hash_end as u32,
    })
}

/// 流式解析状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamState {
    /// 正在收集 24 字节镜像头。
    Header,
    /// 正在收集 8 字节段头。
    SegmentHeader,
    /// 正在读取段数据。
    SegmentData,
    /// 正在读取对齐填充与校验字节。
    Tail,
    /// 正在收集 32 字节 SHA-256 摘要。
    Hash,
    /// 已收齐摘要，后续字节忽略（与 `validate_image` 忽略尾部多余字节一致）。
    Done,
}

/// 流式镜像校验器：控制器无法整包缓冲时逐块喂入。
///
/// 与 [`validate_image`] 对同一份字节给出完全一致的结果（含错误种类），
/// 内存占用为常数（24 + 8 + 32 字节 + SHA-256 上下文）。
pub struct ImageValidator {
    max_len: u64,
    total: u64,
    state: StreamState,
    error: Option<ImageError>,
    header: [u8; IMAGE_HEADER_LEN],
    header_len: usize,
    segment_header: [u8; SEGMENT_HEADER_LEN],
    segment_header_len: usize,
    segment_count: u8,
    segment_index: u8,
    remaining_data: u64,
    unpadded: u64,
    aligned: u64,
    checksum: u8,
    stored_checksum: u8,
    digest: [u8; SHA256_LEN],
    digest_len: usize,
    entry_addr: u32,
    hasher: Sha256,
}

impl fmt::Debug for ImageValidator {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ImageValidator")
            .field("max_len", &self.max_len)
            .field("total", &self.total)
            .field("state", &self.state)
            .field("error", &self.error)
            .finish()
    }
}

impl ImageValidator {
    /// `max_len` 为该镜像允许的最大字节数（例如分区槽大小或 [`crate::OTA_IMAGE_MAX_BYTES`]）。
    pub fn new(max_len: u32) -> Self {
        Self {
            max_len: max_len as u64,
            total: 0,
            state: StreamState::Header,
            error: None,
            header: [0u8; IMAGE_HEADER_LEN],
            header_len: 0,
            segment_header: [0u8; SEGMENT_HEADER_LEN],
            segment_header_len: 0,
            segment_count: 0,
            segment_index: 0,
            remaining_data: 0,
            // unpadded 从镜像头长度起算：24 + Σ(8 + data_len)。
            unpadded: IMAGE_HEADER_LEN as u64,
            aligned: 0,
            checksum: CHECKSUM_SEED,
            stored_checksum: 0,
            digest: [0u8; SHA256_LEN],
            digest_len: 0,
            entry_addr: 0,
            hasher: Sha256::new(),
        }
    }

    /// 已喂入的字节数（与 `max_len` 同域，饱和到 `u32::MAX`）。
    pub fn received(&self) -> u32 {
        if self.total > u32::MAX as u64 {
            u32::MAX
        } else {
            self.total as u32
        }
    }

    /// 喂入一块字节。
    ///
    /// 出错后仍会继续计数（保证 `received()` 等于喂入总字节数），但不再解析；
    /// 首个错误会被记住并在本块结束时返回，最终结论由 [`ImageValidator::finish`] 给出。
    pub fn update(&mut self, chunk: &[u8]) -> Result<(), ImageError> {
        for byte in chunk {
            self.total += 1;
            if self.error.is_some() {
                continue;
            }
            if self.total > self.max_len {
                let _ = self.fail(ImageError::TooLong);
                continue;
            }
            let _ = self.push_byte(*byte);
        }
        match self.error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// 结束并校验；返回规范长度（含 SHA-256）。
    ///
    /// 这是权威结论：先判总长（与 [`validate_image`] 一致），再判记录在案的错误，
    /// 最后按流结束时的解析位置给出与整包校验相同的错误种类。
    pub fn finish(self) -> Result<ImageInfo, ImageError> {
        // 总长优先，和 validate_image 的第一道检查一致。
        if self.total > self.max_len {
            return Err(ImageError::TooLong);
        }
        if let Some(error) = self.error {
            return Err(error);
        }
        match self.state {
            // 镜像头没读全，整包视角下长度不足。
            StreamState::Header => return Err(ImageError::TooShort),
            // 段头/段数据没有读完，整包视角下是段越界。
            StreamState::SegmentHeader | StreamState::SegmentData => {
                return Err(ImageError::SegmentOverrun)
            }
            // 还没读到校验字节。
            StreamState::Tail => return Err(ImageError::TooShort),
            // 读到校验字节但摘要不全：校验和优先级高于长度（与 validate_image 一致）。
            StreamState::Hash => {
                if self.stored_checksum != self.checksum {
                    return Err(ImageError::BadChecksum);
                }
                return Err(ImageError::TooShort);
            }
            StreamState::Done => {}
        }

        if self.stored_checksum != self.checksum {
            return Err(ImageError::BadChecksum);
        }
        let length = self.aligned + SHA256_LEN as u64;
        if self.total < length {
            return Err(ImageError::TooShort);
        }
        let computed = self.hasher.finalize();
        let computed: &[u8] = computed.as_ref();
        if computed != &self.digest[..] {
            return Err(ImageError::BadHash);
        }
        Ok(ImageInfo {
            segment_count: self.segment_count,
            entry_addr: self.entry_addr,
            length: length as u32,
        })
    }

    fn fail(&mut self, error: ImageError) -> Result<(), ImageError> {
        self.error = Some(error);
        Err(error)
    }

    fn push_byte(&mut self, byte: u8) -> Result<(), ImageError> {
        match self.state {
            StreamState::Header => {
                self.header[self.header_len] = byte;
                self.header_len += 1;
                self.hasher.update([byte]);
                if self.header_len == IMAGE_HEADER_LEN {
                    // 头部读全后再判定 magic/段数/入口，保证与整包校验的错误种类一致。
                    if self.header[0] != IMAGE_MAGIC {
                        return self.fail(ImageError::BadMagic);
                    }
                    let segment_count = self.header[1];
                    if segment_count == 0 || segment_count > MAX_SEGMENTS {
                        return self.fail(ImageError::BadSegmentCount);
                    }
                    let entry_addr =
                        u32::from_le_bytes([self.header[4], self.header[5], self.header[6], self.header[7]]);
                    if entry_addr == 0 {
                        return self.fail(ImageError::BadEntry);
                    }
                    self.entry_addr = entry_addr;
                    self.segment_count = segment_count;
                    self.segment_index = 0;
                    self.segment_header_len = 0;
                    self.state = StreamState::SegmentHeader;
                }
            }
            StreamState::SegmentHeader => {
                self.segment_header[self.segment_header_len] = byte;
                self.segment_header_len += 1;
                self.hasher.update([byte]);
                if self.segment_header_len == SEGMENT_HEADER_LEN {
                    let data_len = u32::from_le_bytes([
                        self.segment_header[4],
                        self.segment_header[5],
                        self.segment_header[6],
                        self.segment_header[7],
                    ]) as u64;
                    self.unpadded += SEGMENT_HEADER_LEN as u64 + data_len;
                    self.segment_header_len = 0;
                    self.remaining_data = data_len;
                    if data_len == 0 {
                        self.finish_segment();
                    } else {
                        self.state = StreamState::SegmentData;
                    }
                }
            }
            StreamState::SegmentData => {
                self.hasher.update([byte]);
                self.checksum ^= byte;
                self.remaining_data -= 1;
                if self.remaining_data == 0 {
                    self.finish_segment();
                }
            }
            StreamState::Tail => {
                self.hasher.update([byte]);
                // 当前字节的下标是 total - 1，校验字节位于 aligned - 1。
                if self.total == self.aligned {
                    self.stored_checksum = byte;
                    self.state = StreamState::Hash;
                }
            }
            StreamState::Hash => {
                if self.digest_len < SHA256_LEN {
                    self.digest[self.digest_len] = byte;
                    self.digest_len += 1;
                }
                if self.digest_len == SHA256_LEN {
                    self.state = StreamState::Done;
                }
            }
            StreamState::Done => {}
        }
        Ok(())
    }

    /// 一段数据结束：进入下一段段头，或进入对齐填充/校验字节阶段。
    fn finish_segment(&mut self) {
        self.segment_index += 1;
        if self.segment_index >= self.segment_count {
            self.aligned = align_up_16(self.unpadded + 1);
            self.state = StreamState::Tail;
        } else {
            self.segment_header_len = 0;
            self.state = StreamState::SegmentHeader;
        }
    }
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

    /// 以加密 BLE 交付的一次性令牌证明本机身份；不公开令牌或改变有效期。
    pub fn hotspot_proof(&self, nonce: &str, now_secs: u64) -> Option<[u8; SHA256_LEN]> {
        if !self.is_active(now_secs)
            || nonce.len() != 32
            || !nonce.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return None;
        }
        // 固定长度 nonce + 域分隔 + 128 位随机秘密后缀，避免回传令牌本身。
        let mut digest = Sha256::new();
        digest.update(b"thermo-ap-ota-v1:");
        digest.update(nonce.as_bytes());
        digest.update(b":");
        digest.update(self.hex().as_bytes());
        Some(digest.finalize().into())
    }

    /// 只读校验：已授权、未过期、未使用且与签发值一致；**不**改变任何状态。
    ///
    /// 判定顺序与错误分类和 [`UploadToken::consume`] 完全一致，供无线侧在
    /// 「先校验、稍后再核销」的流程里区分「已过期」与「已使用」。
    pub fn verify(&self, presented: &str, now_secs: u64) -> Result<(), TokenError> {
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
        Ok(())
    }

    /// 核销令牌：有效期 5 分钟，只能成功使用一次。
    pub fn consume(&mut self, presented: &str, now_secs: u64) -> Result<(), TokenError> {
        self.verify(presented, now_secs)?;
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
