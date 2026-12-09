//! OTA：写 inactive 槽 → 校验镜像 → 切槽 → 首启确认 / 未确认回滚。
//!
//! # 流程（与 `protocol/README.md` 的"配网及 OTA"一致）
//!
//! 1. `Session::begin` 用 `OtaUpdater::next_partition()` 选出**非当前运行**的 OTA 槽；
//! 2. `Session::push` 边收边流式校验、边按 4 KiB 扇区写入（每次最多阻塞一个扇区擦写，
//!    温控循环在两次 `push` 之间继续运行）；
//! 3. `Session::commit` 完成校验（SHA-256 + XOR 校验字节），再切槽并把新槽标记为
//!    [`OtaImageState::New`]；
//! 4. 重启后 `on_boot` 做"最小硬件初始化 + 配置读取"自检：通过则
//!    `set_current_ota_state(Valid)`（mark_app_valid），不通过则标记当前槽
//!    `Invalid` 并切回另一个槽（回滚）。
//!
//! # 关于自动回滚
//!
//! 真正由 **bootloader** 执行的自动回滚需要 bootloader 以
//! `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE` 构建；espflash 烧录的预编译 bootloader 默认**没有**开启
//! 该选项（见 esp-bootloader-esp-idf 文档："Without this option, an image left in
//! OtaImageState::New stays selected and starts again after a crash"）。
//! 因此本模块自己承担回滚职责：自检失败时主动标记 `Invalid` 并切回另一个槽。
//! 若新镜像在跑到 `on_boot` 之前就崩溃，则预编译 bootloader 不会自动回滚 —— 这是上板前
//! 必须确认的项（见汇报）。
//!
//! # 镜像校验为什么是流式实现
//!
//! `thermal_core::ota::validate_image(bytes: &[u8])` 需要**整块连续内存**，而镜像上限
//! 1_966_080 字节（1.875 MiB）远大于 ESP32-C3 的 400 KiB SRAM（且本板无 PSRAM），
//! 任何情况下都不可能装进 RAM。因此这里按 ESP-IDF 的真实算法做**流式实现**：
//!
//! - 镜像头 24 字节：magic `0xE9`、段计数 1..=16、入口地址、`hash_appended` 标志；
//! - 每个段：8 字节段头（load_addr u32 + data_len u32）+ data_len 字节数据（data_len 必须是 4 的倍数）；
//! - **XOR 校验字节**：初值 `0xEF`，只对**所有段的数据字节**做异或（**不含**镜像头与段头），
//!   结果写在该 16 字节对齐块的**最后一个字节**：
//!   `aligned = (unpadded + 16) & !15`，校验字节位于 `aligned - 1`（`unpadded` = 段数据结束偏移）；
//! - 其后是 32 字节 SHA-256，覆盖 `[0, aligned)`（含校验字节与填充字节）。
//!
//! 该布局与算法已用本工程 `espflash save-image` 产出的真实镜像逐字节核对通过
//! （见汇报：`checksum_offset=139695`、`calc=0xE9`、`stored=0xE9`、SHA-256 完全一致）。
//!
//! 返回值类型直接复用 `thermal_core::ota::{ImageInfo, ImageError}`；但只要"只对段数据异或 +
//! 校验字节在块尾"这两点与 `validate_image` 不一致，两者对**同一个真实镜像**就会给出不同结论
//! （本工程实测 `validate_image` 对合法镜像返回 `BadChecksum`，见汇报）。
//! 若 `thermal-core` 修正后会提供流式校验器（建议签名
//! `ImageValidator::update(&[u8]) -> Result<(), ImageError>` / `finish() -> Result<ImageInfo, ImageError>`），
//! 本模块可以直接换成它。

// `Session` / `ImageVerifier` 由无线（`feature = "radio"`）的 HTTP OTA 上传路径调用；
// 默认（无无线）构建下不会实例化，因此本模块允许 dead_code。
#![allow(dead_code)]

use alloc::{vec, vec::Vec};

use esp_bootloader_esp_idf::{
    ota::OtaImageState,
    ota_updater::OtaUpdater,
    partitions::{
        AppPartitionSubType, FlashStorage, PARTITION_TABLE_MAX_LEN, PartitionEntry, PartitionTable,
        read_partition_table,
    },
};
use sha2::{Digest, Sha256};
use thermal_core::{
    OTA_IMAGE_MAX_BYTES,
    ota::{ImageError, ImageInfo},
};

/// ESP-IDF app 镜像魔数。
const IMAGE_MAGIC: u8 = 0xE9;
/// 镜像头长度。
const IMAGE_HEADER_LEN: usize = 24;
/// 段头长度（load_addr u32 + data_len u32）。
const SEGMENT_HEADER_LEN: usize = 8;
/// 段数量上限。
const MAX_SEGMENTS: u8 = 16;
/// XOR 校验初值。
const CHECKSUM_INIT: u8 = 0xEF;
/// 摘要长度。
const DIGEST_LEN: usize = 32;
/// `data` 类型的原始 type 值（App = 0）。
const RAW_TYPE_APP: u8 = 0;

/// OTA 操作错误。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtaError {
    /// 找不到可用的 OTA 槽（分区表缺少 otadata / 两个以上 ota 槽）。
    NoSlot,
    /// 目标槽在会话期间发生变化（正常单线程流程下不会发生）。
    SlotChanged,
    /// 镜像超过槽容量或协议上限。
    TooLarge,
    /// flash 读写失败。
    Storage,
    /// 镜像校验失败。
    Invalid(ImageError),
}

impl From<ImageError> for OtaError {
    fn from(error: ImageError) -> Self {
        OtaError::Invalid(error)
    }
}

/// 启动时的 OTA 状态处理结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootOutcome {
    /// 处于 New/PendingVerify 且自检通过：已 mark_app_valid。
    Confirmed,
    /// 处于 New/PendingVerify 且自检失败：已标记 Invalid 并切回另一个槽。
    RolledBack,
    /// 不处于待确认状态，无需处理。
    NotPending,
    /// 分区表/otadata 不可用（例如首次上电尚未写过 otadata），不影响正常启动。
    Unknown,
}

/// 启动自检与 mark_app_valid / 回滚。
///
/// `self_check_ok` 由调用方在"最小硬件初始化 + 配置读取"完成后给出。
pub fn on_boot(flash: &mut FlashStorage<'_>, self_check_ok: bool) -> BootOutcome {
    let mut buffer = [0u8; PARTITION_TABLE_MAX_LEN];
    let mut updater = match OtaUpdater::new(flash, &mut buffer) {
        Ok(updater) => updater,
        Err(_) => return BootOutcome::Unknown,
    };

    let state = match updater.current_ota_state() {
        Ok(state) => state,
        // 首次上电 otadata 还没有有效条目：不是错误。
        Err(_) => return BootOutcome::Unknown,
    };

    if state != OtaImageState::New && state != OtaImageState::PendingVerify {
        return BootOutcome::NotPending;
    }

    if self_check_ok {
        match updater.set_current_ota_state(OtaImageState::Valid) {
            Ok(()) => BootOutcome::Confirmed,
            Err(_) => BootOutcome::Unknown,
        }
    } else {
        // 新镜像没有通过自检：标记当前槽无效并切回另一个槽。
        let _ = updater.set_current_ota_state(OtaImageState::Invalid);
        match updater.activate_next_partition() {
            Ok(()) => BootOutcome::RolledBack,
            Err(_) => BootOutcome::Unknown,
        }
    }
}

/// 一次 OTA 会话。
pub struct Session {
    /// 本次要写入的槽。
    entry: PartitionEntry,
    slot: AppPartitionSubType,
    /// 槽容量（字节）。
    capacity: u32,
    /// 已写入槽的字节数（分区内相对偏移）。
    written: u32,
    /// 4 KiB 扇区缓冲，避免每个小分片都触发一次读-改-写。
    buffer: Vec<u8>,
    buffered: usize,
    /// 流式镜像校验器。
    verifier: ImageVerifier,
}

impl Session {
    /// 开始一次 OTA：选出 inactive 槽并准备好扇区缓冲。
    ///
    /// 注意：`OtaUpdater::new` 会遍历整张分区表并调用 `PartitionEntry::partition_type()`，
    /// 因此分区表里不能出现 `esp-bootloader-esp-idf` 无法映射的 data 子类型
    /// （否则该 crate 会 `unwrap!` panic）。`partitions.csv` 的 `storage` 已用 `0x06`。
    pub fn begin(flash: &mut FlashStorage<'_>) -> Result<Self, OtaError> {
        let mut buffer = [0u8; PARTITION_TABLE_MAX_LEN];

        let (slot, capacity) = {
            let mut updater = OtaUpdater::new(flash, &mut buffer).map_err(|_| OtaError::NoSlot)?;
            let (region, slot) = updater.next_partition().map_err(|_| OtaError::NoSlot)?;
            (slot, region.partition_size() as u32)
        };

        let table = read_partition_table(flash, &mut buffer).map_err(|_| OtaError::NoSlot)?;
        let entry = find_app_entry(&table, slot).ok_or(OtaError::NoSlot)?;

        let capacity = capacity.min(OTA_IMAGE_MAX_BYTES);

        Ok(Self {
            entry,
            slot,
            capacity,
            written: 0,
            buffer: vec![0u8; SECTOR_SIZE],
            buffered: 0,
            verifier: ImageVerifier::new(),
        })
    }

    /// 目标槽。
    pub fn slot(&self) -> AppPartitionSubType {
        self.slot
    }

    /// 目标槽容量（字节，已按协议上限裁剪）。
    pub fn capacity(&self) -> u32 {
        self.capacity
    }

    /// 追加一段上传数据：先流式校验，再按扇区落盘。
    pub fn push(&mut self, flash: &mut FlashStorage<'_>, chunk: &[u8]) -> Result<(), OtaError> {
        if self.written + self.buffered as u32 + chunk.len() as u32 > self.capacity {
            return Err(OtaError::TooLarge);
        }

        // 先校验：坏镜像尽早拒绝，避免无谓写入。
        self.verifier.push(chunk)?;

        for &byte in chunk {
            if self.buffered == self.buffer.len() {
                self.flush(flash)?;
            }
            self.buffer[self.buffered] = byte;
            self.buffered += 1;
        }
        Ok(())
    }

    /// 结束会话：写净缓冲、完成校验、切槽并标记为新镜像。
    pub fn commit(mut self, flash: &mut FlashStorage<'_>) -> Result<ImageInfo, OtaError> {
        self.flush(flash)?;
        let info = self.verifier.finish()?;

        let mut buffer = [0u8; PARTITION_TABLE_MAX_LEN];
        let mut updater = OtaUpdater::new(flash, &mut buffer).map_err(|_| OtaError::NoSlot)?;

        // 会话期间槽选择不应该变化；变了就拒绝切槽（宁可不升级）。
        let (_, current) = updater.next_partition().map_err(|_| OtaError::NoSlot)?;
        if current != self.slot {
            return Err(OtaError::SlotChanged);
        }

        updater.activate_next_partition().map_err(|_| OtaError::Storage)?;
        // 应用在激活镜像时标记 New；下一次启动由 `on_boot` 确认或回滚。
        updater
            .set_current_ota_state(OtaImageState::New)
            .map_err(|_| OtaError::Storage)?;

        Ok(info)
    }

    /// 放弃会话：不切槽，下次启动仍然运行旧镜像。
    pub fn abort(self) -> Result<(), OtaError> {
        Ok(())
    }

    /// 把缓冲里的数据写进槽。
    fn flush(&mut self, flash: &mut FlashStorage<'_>) -> Result<(), OtaError> {
        if self.buffered == 0 {
            return Ok(());
        }
        let mut region = self.entry.as_flash_region(flash);
        region
            .write(self.written, &self.buffer[..self.buffered])
            .map_err(|_| OtaError::Storage)?;
        self.written += self.buffered as u32;
        self.buffered = 0;
        Ok(())
    }
}

/// flash 扇区大小（`esp-storage` 的 `ERASE_SIZE` 同为 4096）。
const SECTOR_SIZE: usize = 4096;

/// 按原始 type/subtype 查找 app 分区，避免调用会 panic 的 `partition_type()`。
fn find_app_entry(table: &PartitionTable<'_>, slot: AppPartitionSubType) -> Option<PartitionEntry> {
    let wanted = slot as u8;
    table
        .iter()
        .find(|entry| entry.raw_type() == RAW_TYPE_APP && entry.raw_subtype() == wanted)
}

/// 流式 ESP-IDF app 镜像校验器（`thermal_core::ota::validate_image` 的等价流式版本）。
pub struct ImageVerifier {
    phase: Phase,
    /// 复用的小缓冲：镜像头（24）与段头（8）共用。
    small: [u8; IMAGE_HEADER_LEN],
    small_len: usize,
    segment_count: u8,
    segments_seen: u8,
    segment_data_left: u32,
    entry_addr: u32,
    checksum: u8,
    hasher: Option<Sha256>,
    /// 已接收字节数。
    received: u32,
    /// 对齐后的镜像长度（不含尾部摘要）。
    aligned_len: u32,
    /// 校验字节之前剩余的对齐填充字节数。
    pad_left: u32,
    /// 累计段数据长度（用于 SegmentOverrun 判定）。
    payload_len: u32,
    digest: [u8; DIGEST_LEN],
    digest_len: usize,
}

/// 校验状态机的阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// 收镜像头。
    Header,
    /// 收段头。
    SegmentHeader,
    /// 收段数据。
    SegmentData,
    /// 段数据之后、校验字节之前的 16 字节对齐填充。
    Padding,
    /// 16 字节对齐块的最后一个字节，即 XOR 校验字节。
    Checksum,
    /// 收尾部 SHA-256。
    Digest,
    /// 已完成。
    Complete,
}

impl ImageVerifier {
    /// 新建校验器。
    pub fn new() -> Self {
        Self {
            phase: Phase::Header,
            small: [0u8; IMAGE_HEADER_LEN],
            small_len: 0,
            segment_count: 0,
            segments_seen: 0,
            segment_data_left: 0,
            entry_addr: 0,
            checksum: CHECKSUM_INIT,
            hasher: Some(Sha256::new()),
            received: 0,
            aligned_len: 0,
            pad_left: 0,
            payload_len: 0,
            digest: [0u8; DIGEST_LEN],
            digest_len: 0,
        }
    }

    /// 喂入一段数据。返回 `Err` 表示镜像非法，调用方应放弃本次 OTA。
    pub fn push(&mut self, bytes: &[u8]) -> Result<(), ImageError> {
        for &byte in bytes {
            if self.phase == Phase::Complete {
                // 摘要之后不应再有数据。
                return Err(ImageError::TooLong);
            }
            if self.received >= OTA_IMAGE_MAX_BYTES {
                return Err(ImageError::TooLong);
            }
            self.received += 1;

            // 摘要字节本身不参与哈希；其余全部参与（含校验字节与对齐填充）。
            if self.phase != Phase::Digest {
                if let Some(hasher) = self.hasher.as_mut() {
                    hasher.update([byte]);
                }
            }

            // XOR 校验**只覆盖段数据字节**（初值 0xEF）：镜像头与段头不参与。
            // 依据 ESP-IDF `esp_image_format.c`：checksum_word 只在 process_segment_data
            // 里按 32 位字累积，而 process_checksum 读的是填充块最后一个字节。
            if self.phase == Phase::SegmentData {
                self.checksum ^= byte;
            }

            self.advance(byte)?;
        }
        Ok(())
    }

    /// 结束输入并返回镜像信息。
    pub fn finish(self) -> Result<ImageInfo, ImageError> {
        if self.phase != Phase::Complete {
            return Err(ImageError::TooShort);
        }
        Ok(ImageInfo {
            segment_count: self.segment_count,
            entry_addr: self.entry_addr,
            length: self.aligned_len + DIGEST_LEN as u32,
        })
    }

    /// 单字节状态机推进。
    fn advance(&mut self, byte: u8) -> Result<(), ImageError> {
        match self.phase {
            Phase::Header => {
                self.small[self.small_len] = byte;
                self.small_len += 1;
                if self.small_len == IMAGE_HEADER_LEN {
                    self.finish_header()?;
                }
            }
            Phase::SegmentHeader => {
                self.small[self.small_len] = byte;
                self.small_len += 1;
                if self.small_len == SEGMENT_HEADER_LEN {
                    self.finish_segment_header()?;
                }
            }
            Phase::SegmentData => {
                self.segment_data_left -= 1;
                if self.segment_data_left == 0 {
                    self.segments_seen += 1;
                    if self.segments_seen == self.segment_count {
                        self.begin_tail();
                    } else {
                        self.begin_segment_header();
                    }
                }
            }
            Phase::Padding => {
                self.pad_left -= 1;
                if self.pad_left == 0 {
                    self.phase = Phase::Checksum;
                }
            }
            Phase::Checksum => {
                // 校验字节是该 16 字节对齐块的最后一个字节。
                if self.checksum != byte {
                    return Err(ImageError::BadChecksum);
                }
                self.phase = Phase::Digest;
            }
            Phase::Digest => {
                self.digest[self.digest_len] = byte;
                self.digest_len += 1;
                if self.digest_len == DIGEST_LEN {
                    self.finish_digest()?;
                }
            }
            Phase::Complete => {}
        }
        Ok(())
    }

    /// 镜像头收全。
    fn finish_header(&mut self) -> Result<(), ImageError> {
        if self.small[0] != IMAGE_MAGIC {
            return Err(ImageError::BadMagic);
        }

        let segment_count = self.small[1];
        if segment_count == 0 || segment_count > MAX_SEGMENTS {
            return Err(ImageError::BadSegmentCount);
        }
        self.segment_count = segment_count;

        let entry_addr = u32::from_le_bytes([self.small[4], self.small[5], self.small[6], self.small[7]]);
        if !is_valid_entry(entry_addr) {
            return Err(ImageError::BadEntry);
        }
        self.entry_addr = entry_addr;

        // header[23] != 0 表示镜像尾部带 SHA-256。OTA 镜像必须带摘要，否则无法做完整性校验。
        if self.small[23] == 0 {
            return Err(ImageError::BadHash);
        }

        self.begin_segment_header();
        Ok(())
    }

    /// 段头收全。
    fn finish_segment_header(&mut self) -> Result<(), ImageError> {
        let data_len = u32::from_le_bytes([self.small[4], self.small[5], self.small[6], self.small[7]]);
        if data_len == 0 || data_len % 4 != 0 {
            return Err(ImageError::SegmentOverrun);
        }
        self.payload_len = self
            .payload_len
            .checked_add(data_len)
            .ok_or(ImageError::SegmentOverrun)?;
        if self.payload_len > OTA_IMAGE_MAX_BYTES {
            return Err(ImageError::SegmentOverrun);
        }
        self.segment_data_left = data_len;
        self.phase = Phase::SegmentData;
        Ok(())
    }

    /// 准备读下一个段头。
    fn begin_segment_header(&mut self) {
        self.small_len = 0;
        self.phase = Phase::SegmentHeader;
    }

    /// 全部段数据收完后进入"对齐填充 → 校验字节 → 摘要"的收尾阶段。
    ///
    /// ESP-IDF `process_checksum`：`unpadded` = 段数据结束偏移，
    /// `length = (unpadded + 1 + 15) & !15`（= `(unpadded + 16) & !15`），
    /// 校验字节读取的是这块 16 字节区域的**最后一个字节**（`unpadded + length - 1`）。
    /// 因此校验字节之前有 `length - 1 - unpadded` 个填充字节（espflash 写 0x00）。
    fn begin_tail(&mut self) {
        let unpadded = self.received;
        let aligned = (unpadded + 16) & !15;
        self.aligned_len = aligned;

        let pad_left = aligned - 1 - unpadded;
        if pad_left == 0 {
            self.phase = Phase::Checksum;
        } else {
            self.pad_left = pad_left;
            self.phase = Phase::Padding;
        }
    }

    /// 摘要收全并比对。
    fn finish_digest(&mut self) -> Result<(), ImageError> {
        let hasher = self.hasher.take().ok_or(ImageError::BadHash)?;
        let computed = hasher.finalize();
        if computed.as_slice() != &self.digest[..] {
            return Err(ImageError::BadHash);
        }
        self.phase = Phase::Complete;
        Ok(())
    }
}

/// 入口地址是否落在 ESP32-C3 的 flash 映射区（IROM 0x4200_0000 或 DROM 0x3C00_0000）。
///
/// esp-hal 应用的 `_start` 在 `.text`（IROM），因此正常镜像必然落在这里。
fn is_valid_entry(entry_addr: u32) -> bool {
    const DROM: core::ops::Range<u32> = 0x3C00_0000..0x3E00_0000;
    const IROM: core::ops::Range<u32> = 0x4200_0000..0x4300_0000;
    DROM.contains(&entry_addr) || IROM.contains(&entry_addr)
}
