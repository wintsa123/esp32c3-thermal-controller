//! 运行记录（时间序列）的 flash 适配层：把 [`Storage`]（`storage` 分区）接到
//! `thermal_core::records` 的 [`SlotFlash`] 抽象上。
//!
//! 全部格式、页缓冲、环形槽位与掉电恢复逻辑都在 `thermal_core::records`（主机可测）；
//! 这里只负责：
//!
//! 1. 把 `storage` 分区偏移映射成 flash 绝对地址；
//! 2. 用 `esp-storage` 的 **NOR 编程**（`write_nor`，不擦除）实现追加写，
//!    用 `erase` 实现记录开始时的整槽擦除 —— 一条记录生命周期内每个槽只擦一次；
//! 3. 把 [`RecordWriter`] 暴露给主循环（写）与 HTTP（读）。
//!
//! RAM 预算：`RecordWriter` 内只有一个 500 字节（100 点）的 4 字节对齐页缓冲
//! （[`thermal_core::records::RECORD_FLUSH_BYTES`]）+ 10 条记录元数据（约 400 B），
//! 合计约 1 KiB，远低于 4 KiB 上限，且不占任务栈。

#![allow(dead_code)]

use alloc::string::String;

use esp_bootloader_esp_idf::partitions::FlashStorage;
use thermal_core::records::{
    self, RecordError, RecordInfo, RecordWriter, SampleInput, SlotFlash,
};

use crate::store::Storage;

/// 运行记录状态：内部是纯逻辑的 [`RecordWriter`]。
pub struct RecordStore {
    writer: RecordWriter,
}

impl RecordStore {
    /// 开机扫描 10 个槽位（身份头 + 检查点 + CRC）；损坏/未完成的槽按空槽跳过，不 panic。
    ///
    /// 没有 `storage` 分区时退化为空写入器（记录功能禁用）。
    pub fn new(storage: Option<&Storage>, flash: &mut FlashStorage<'_>) -> Self {
        let writer = match storage {
            Some(storage) => {
                let mut bridge = RecordFlash { storage, flash };
                RecordWriter::load(&mut bridge)
            }
            None => RecordWriter::empty(),
        };
        Self { writer }
    }

    /// 开始一条新记录（风扇开始工作的那一刻）。
    pub fn begin(
        &mut self,
        storage: &Storage,
        flash: &mut FlashStorage<'_>,
        uptime_sec: u32,
        now_ms: u64,
    ) -> Result<(), RecordError> {
        let mut bridge = RecordFlash { storage, flash };
        self.writer.begin(&mut bridge, uptime_sec, now_ms)
    }

    /// 追加一个采样点。
    pub fn push_sample(
        &mut self,
        storage: &Storage,
        flash: &mut FlashStorage<'_>,
        input: SampleInput,
        now_ms: u64,
    ) -> Result<(), RecordError> {
        let mut bridge = RecordFlash { storage, flash };
        self.writer.push_sample(&mut bridge, input, now_ms)
    }

    /// 强制落盘（OTA 开始等；记录继续）。
    pub fn flush(
        &mut self,
        storage: &Storage,
        flash: &mut FlashStorage<'_>,
        now_ms: u64,
    ) -> Result<(), RecordError> {
        let mut bridge = RecordFlash { storage, flash };
        self.writer.flush(&mut bridge, now_ms)
    }

    /// 结束记录（风扇停止 / 复位前）。
    pub fn finish(
        &mut self,
        storage: &Storage,
        flash: &mut FlashStorage<'_>,
        now_ms: u64,
    ) -> Result<(), RecordError> {
        let mut bridge = RecordFlash { storage, flash };
        self.writer.finish(&mut bridge, now_ms)
    }

    /// 是否有正在写入的记录。
    pub fn is_recording(&self) -> bool {
        self.writer.is_recording()
    }

    /// 全部记录（新→旧）。
    pub fn records(&self) -> heapless::Vec<RecordInfo, { records::RECORD_SLOT_COUNT }> {
        self.writer.records()
    }

    /// 全部记录元数据的 JSON（`GET /api/v1/records`）。
    pub fn records_json(&self) -> Option<String> {
        records::records_json(&self.writer.records())
    }

    /// 按 id 查找记录。
    pub fn header_of(&self, id: u32) -> Option<RecordInfo> {
        self.writer.find(id)
    }

    /// 读出一段已落盘采样字节。
    pub fn read_samples(
        &self,
        storage: &Storage,
        flash: &mut FlashStorage<'_>,
        id: u32,
        start_sample: u32,
        buf: &mut [u8],
    ) -> Option<usize> {
        let mut bridge = RecordFlash { storage, flash };
        self.writer.read_samples(&mut bridge, id, start_sample, buf)
    }
}

/// `SlotFlash` 的 flash 实现：槽位偏移 → `storage` 分区偏移 → flash 绝对地址。
struct RecordFlash<'a, 'd> {
    storage: &'a Storage,
    flash: &'a mut FlashStorage<'d>,
}

impl SlotFlash for RecordFlash<'_, '_> {
    fn erase_slot(&mut self, slot: usize) -> bool {
        if slot >= records::RECORD_SLOT_COUNT {
            return false;
        }
        let base = records::slot_offset(slot);
        self.storage
            .erase_at(self.flash, base, base + records::RECORD_SLOT_BYTES)
            .is_ok()
    }

    fn program(&mut self, slot: usize, offset: u32, bytes: &[u8]) -> bool {
        if slot >= records::RECORD_SLOT_COUNT || offset >= records::RECORD_SLOT_BYTES {
            return false;
        }
        let base = records::slot_offset(slot);
        self.storage
            .program_at(self.flash, base + offset, bytes)
            .is_ok()
    }

    fn read(&mut self, slot: usize, offset: u32, bytes: &mut [u8]) -> bool {
        if slot >= records::RECORD_SLOT_COUNT || offset >= records::RECORD_SLOT_BYTES {
            return false;
        }
        let base = records::slot_offset(slot);
        self.storage
            .read_at(self.flash, base + offset, bytes)
            .is_ok()
    }
}

/// 把记录错误转成日志里的短文本。
pub fn error_text(error: RecordError) -> &'static str {
    match error {
        RecordError::Flash => "flash",
        RecordError::NotRecording => "not_recording",
        RecordError::JournalFull => "journal_full",
    }
}
