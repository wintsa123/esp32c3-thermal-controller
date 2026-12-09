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
//!    `Invalid` 并切回另一个槽（回滚）。判定策略取自 `thermal_core::boot::decide`
//!    （主机测试覆盖），本模块只做状态映射与执行。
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
//! # 镜像校验
//!
//! 用 `thermal_core::ota::ImageValidator`（流式）逐块校验，**本模块不再自带校验算法**：
//! `ImageValidator::update(chunk)` 边收边校验，`finish()` 给出权威结论，两者与整包版
//! `thermal_core::ota::validate_image` 对同一份字节给出完全一致的结果（含错误种类）。
//!
//! 必须在流式校验器里做（而不是攒齐后调 `validate_image`）的原因：镜像上限
//! 1_966_080 字节（1.875 MiB）远大于 ESP32-C3 的 400 KiB SRAM，且本板无 PSRAM，
//! 整包缓冲在任何情况下都不可能。
//!
//! ESP-IDF 镜像结构（供对照，校验细则在 `thermal-core`）：
//!
//! - 镜像头 24 字节：magic `0xE9`、段计数 1..=16、入口地址、`hash_appended` 标志；
//! - 每个段：8 字节段头（load_addr u32 + data_len u32）+ data_len 字节数据（4 的倍数）；
//! - XOR 校验字节：初值 `0xEF`，只对**所有段的数据字节**异或（不含镜像头与段头），
//!   值写在该 16 字节对齐块的**最后一个字节**（`aligned - 1`）；
//! - 其后 32 字节 SHA-256，覆盖 `[0, aligned)`（含校验字节与填充字节）。
//!
//! 该结构已用本工程 `espflash save-image` 产出的真实镜像 `thermal-controller.bin`
//! （139,728 字节）逐字节核对：`unpadded=139680`、`aligned=139696`、校验字节 @139695 = `0xF1`
//! 且与计算值相等、`sha256(0..139696)` 与尾部摘要一致。
//!
//! # 失败即放弃
//!
//! `Session` 在校验失败或写入失败时由调用方 `abort()`：**不切槽**，因此 otadata 仍指向旧镜像，
//! 半写入的 inactive 槽不会被启动。`ImageError` 通过 [`OtaError::Invalid`] 原样上抛，
//! 供 HTTP 层区分"不是镜像"（4xx）与"写 flash 失败"（5xx）。

// `Session` 由无线（`feature = "radio"`）的 HTTP OTA 上传路径调用；
// 默认（无无线）构建下不会实例化，因此本模块允许 dead_code。
#![allow(dead_code)]

use alloc::{vec, vec::Vec};

use esp_bootloader_esp_idf::{
    ota::OtaImageState as EspOtaImageState,
    ota_updater::OtaUpdater,
    partitions::{
        AppPartitionSubType, FlashStorage, PARTITION_TABLE_MAX_LEN, PartitionEntry, PartitionTable,
        read_partition_table,
    },
};
use thermal_core::{
    OTA_IMAGE_MAX_BYTES,
    boot::{self, BootAction},
    ota::{ImageError, ImageInfo, ImageValidator},
};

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
/// `self_check_ok` 由调用方在"最小硬件初始化 + 配置读取"完成后给出
/// （自检项的完整定义见 `thermal_core::boot::SelfCheck` 的五个字段）。
///
/// # 策略来源
///
/// "什么状态该确认、什么状态该回滚"这一**策略**在 [`thermal_core::boot::decide`]，
/// 由 `thermal-core` 的主机测试覆盖；本函数只做两件事：
///
/// 1. 把 otadata 的 `EspOtaImageState` 映射为策略层的 [`thermal_core::boot::OtaImageState`]；
/// 2. 执行 [`BootAction`] 对应的 otadata 写入。
///
/// `New`/`PendingVerify` 之外的状态一律得到 [`BootAction::None`]（不动 otadata），
/// 因此**不会**对已确认/已回滚/无记录的槽重复动作，避免重启循环。
///
/// # bootloader 侧自动回滚的限制
///
/// 真正由 **bootloader** 执行的自动回滚需要它以 `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE` 构建；
/// espflash 烧录的预编译 bootloader 默认**没有**开启该选项（见 esp-bootloader-esp-idf 文档：
/// "Without this option, an image left in OtaImageState::New stays selected and starts again
/// after a crash"）。因此回滚职责落在本函数：自检失败时主动标记当前槽 `Invalid` 并切回另一个槽。
/// 若新镜像在跑到本函数之前就崩溃，预编译 bootloader 不会自动回滚 —— 上板前必须确认。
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

    match boot::decide(map_state(state), self_check_ok) {
        // 自检通过：确认当前镜像有效，取消回滚。
        BootAction::Confirm => match updater.set_current_ota_state(EspOtaImageState::Valid) {
            Ok(()) => BootOutcome::Confirmed,
            Err(_) => BootOutcome::Unknown,
        },
        // 自检失败：标记当前槽无效并切回另一个槽（与策略一致，忽略标记失败以免阻断回滚）。
        BootAction::Rollback => {
            let _ = updater.set_current_ota_state(EspOtaImageState::Invalid);
            match updater.activate_next_partition() {
                Ok(()) => BootOutcome::RolledBack,
                Err(_) => BootOutcome::Unknown,
            }
        }
        // 无需动作：保持 otadata 原样。
        BootAction::None => BootOutcome::NotPending,
    }
}

/// 把 esp-bootloader 的 otadata 状态映射到 `thermal_core::boot` 的策略层取值。
///
/// `EspOtaImageState` 是 `#[non_exhaustive]`：将来新增的取值统一按 `Undefined` 处理，
/// 策略层对 `Undefined` 返回 [`BootAction::None`]（不动 otadata），是安全兜底。
fn map_state(state: EspOtaImageState) -> boot::OtaImageState {
    match state {
        EspOtaImageState::New => boot::OtaImageState::New,
        EspOtaImageState::PendingVerify => boot::OtaImageState::PendingVerify,
        EspOtaImageState::Valid => boot::OtaImageState::Valid,
        EspOtaImageState::Invalid => boot::OtaImageState::Invalid,
        EspOtaImageState::Aborted => boot::OtaImageState::Aborted,
        // `Undefined` 与未来新增的未知取值。
        _ => boot::OtaImageState::Undefined,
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
    /// 流式镜像校验器（算法在 `thermal_core`，本模块不再自带）。
    validator: ImageValidator,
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
            // 校验上限取槽容量：超过即 ImageError::TooLong，与 validate_image 的 max_len 语义一致。
            validator: ImageValidator::new(capacity),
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

        // 先校验（thermal_core::ota::ImageValidator）：坏镜像尽早拒绝，避免无谓写入。
        // 首个错误会被记住并在本块返回；调用方据此 abort()，不切槽。
        self.validator.update(chunk)?;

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
        // 权威结论：与整包版 validate_image 完全一致（含错误种类）。
        let info = self.validator.finish()?;

        let mut buffer = [0u8; PARTITION_TABLE_MAX_LEN];
        let mut updater = OtaUpdater::new(flash, &mut buffer).map_err(|_| OtaError::NoSlot)?;

        // 会话期间槽选择不应该变化；变了就拒绝切槽（宁可不升级）。
        let (_, current) = updater.next_partition().map_err(|_| OtaError::NoSlot)?;
        if current != self.slot {
            return Err(OtaError::SlotChanged);
        }

        updater.activate_next_partition().map_err(|_| OtaError::Storage)?;
        // 应用在激活镜像时标记 New；下一次启动由 `on_boot`（策略 `thermal_core::boot::decide`）确认或回滚。
        updater
            .set_current_ota_state(EspOtaImageState::New)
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
