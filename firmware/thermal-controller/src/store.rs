//! 持久化：`storage` 分区（`data, 0x06`, 0x3E0000, 128 KiB）内的自管双槽记录。
//!
//! # 为什么不用 `esp-nvs`
//!
//! 任务允许"优先 esp-nvs，不可用则改用自己的记录格式"。这里选择后者，原因：
//!
//! 1. `esp-nvs` 不在本项目已锁定的依赖里（1.2.x 线），引入它会再动一遍 Cargo.toml 与 feature；
//! 2. 分区表把 `nvs`（24 KiB）划给 IDF 语义的键值区，而 `storage`（128 KiB）明确是"预留数据区"，
//!    正好承载自有格式；两者互不干扰，后续要加 `esp-nvs` 也无需迁移；
//! 3. 自有格式能与 `thermal_core::store` 的 `TCFG` 记录（magic + version + len + CRC32）直接对接，
//!    CRC 校验、双槽回退、原子切换全部在 `no_std` 下可控、可测。
//!
//! # 记录与双槽
//!
//! 每个逻辑对象有 A/B 两个槽（各 8 KiB），槽内放一条
//! `thermal_core::store::encode_record` 记录：
//!
//! ```text
//! payload = seq: u32 LE || body
//! record  = "TCFG" | version u8 | payload_len u16 LE | payload | crc32(payload) LE
//! ```
//!
//! 读取按 `seq` 从新到旧优先选 CRC 有效的槽；设备配置还必须能解析并通过配置校验。
//! 写入时写到 **另一个槽**（seq 较小或空的那个）并写入 `seq + 1`。这样任何时刻掉电
//! 最多丢最后一次写入，旧记录仍然完整。
//!
//! # 热点开关与旧数据
//!
//! 旧的两份路由器凭据记录保留原样（回滚可用）；新固件既不读取也不覆盖。
//! 热点只持久化一个布尔值，密码与 SSID 后缀只存在于运行内存。
//!
//! # 为什么按 label 查找分区
//!
//! `esp-bootloader-esp-idf` 0.6.0 的 `PartitionEntry::partition_type()` 对无法映射的 data 子类型会
//! `unwrap!` panic（例如旧的 `storage, data, 0x40`）。所以这里只比较 `label_as_str()`，
//! 完全不触碰 `partition_type()`，避免任何分区表取值路径上的 panic。

// 写入热点开关与配置的接口由无线（`feature = "radio"`）路径调用；
// 默认（无无线）构建只用到读取与 `save_*` 之外的少数路径，因此允许 dead_code。
#![allow(dead_code)]

use alloc::{vec, vec::Vec};

use esp_bootloader_esp_idf::partitions::{
    read_partition_table, FlashStorage, PartitionEntry, PARTITION_TABLE_MAX_LEN,
};
use thermal_core::{config::DeviceConfig, store as core_store, CONFIG_MAX_BYTES};

/// 分区表中持久化区的 label。
const STORAGE_LABEL: &str = "storage";

/// config 的 A/B 槽起始偏移（分区内相对偏移）。
const CONFIG_SLOTS: [u32; 2] = [0x0000, 0x2000];
/// BLE 配对记录独占后续两槽，不覆盖配置或 STA 凭据。
#[cfg(feature = "radio")]
const BLE_BOND_SLOTS: [u32; 2] = [0x8000, 0xA000];
/// 独立双槽，配置、旧凭据、BLE 配对槽及分区表均不迁移。
#[cfg(feature = "radio")]
const HOTSPOT_SLOTS: [u32; 2] = [0xC000, 0xE000];
// `0x4000`、`0x6000` 是旧版路由器凭据槽：本模块既不读也不写；运行记录模块已把它们
// 连同 `0x10000..0x20000` 一起回收为 10 个 8 KiB 槽位（首次使用前整槽擦除，
// 旧记录 magic "TCFG" 与运行记录的 "TRC1" 不同，天然不会被误读）。
/// 单槽容量（8 KiB，含记录头尾）。
const SLOT_SIZE: u32 = 0x2000;
/// 记录头：`"TCFG"`(4) + version(1) + payload_len u16 LE(2)。
const RECORD_HEADER_LEN: usize = 7;
/// 记录尾：crc32 LE(4)。
const RECORD_TRAILER_LEN: usize = 4;
/// payload 开头的序号长度。
const SEQ_LEN: usize = 4;

/// 持久化错误。全部不 panic。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreError {
    /// 分区表里找不到 `storage` 分区。
    NoPartition,
    /// 分区读取/写入失败。
    Storage,
    /// 记录超过槽容量或超过协议上限。
    TooLarge,
    /// 配置序列化失败。
    Json,
}

/// `storage` 分区的访问器。只保存一个 32 字节的分区表条目，不借用 flash。
pub struct Storage {
    entry: PartitionEntry,
}

impl Storage {
    /// 分区内任意偏移读（运行记录槽位用；与既有 A/B 槽位互不重叠）。
    ///
    /// 运行记录区是 `0x4000..0x8000`（回收的旧凭据槽）与 `0x10000..0x20000`，
    /// 既有 config/BLE 配对/热点槽位只用到 `0x0000..0x4000` 与 `0x8000..0x10000`，
    /// 因此这里不会写坏既有记录。
    pub fn read_at(
        &self,
        flash: &mut FlashStorage<'_>,
        offset: u32,
        bytes: &mut [u8],
    ) -> Result<(), StoreError> {
        let mut region = self.entry.as_flash_region(flash);
        region.read(offset, bytes).map_err(|_| StoreError::Storage)
    }

    /// 分区内擦除一个范围（按 4 KiB 扇区对齐；运行记录槽位整槽擦除用）。
    pub fn erase_at(
        &self,
        flash: &mut FlashStorage<'_>,
        from: u32,
        to: u32,
    ) -> Result<(), StoreError> {
        if from >= to || to > self.entry.len() {
            return Err(StoreError::TooLarge);
        }
        let mut region = self.entry.as_flash_region(flash);
        region.erase(from, to).map_err(|_| StoreError::Storage)
    }

    /// 分区内**追加编程**（NOR 语义：只把 1 写成 0，不擦除；目标区必须已擦除）。
    ///
    /// 运行记录的采样区与检查点日志都靠它追加，避免反复擦除同一扇区。
    /// `offset` 与 `bytes.len()` 必须是 4 的倍数（由 `thermal_core::records` 的
    /// `plan_program` 保证）。
    pub fn program_at(
        &self,
        flash: &mut FlashStorage<'_>,
        offset: u32,
        bytes: &[u8],
    ) -> Result<(), StoreError> {
        let end = offset
            .checked_add(bytes.len() as u32)
            .ok_or(StoreError::TooLarge)?;
        if bytes.is_empty() || end > self.entry.len() {
            return Err(StoreError::TooLarge);
        }
        flash
            .write_nor(self.entry.offset() + offset, bytes)
            .map_err(|_| StoreError::Storage)
    }

    /// 读取分区表并按 label 找到 `storage` 分区。
    ///
    /// 分区表缓冲区（`PARTITION_TABLE_MAX_LEN` = 0xC00）放在栈上，函数返回后即可复用。
    pub fn new(flash: &mut FlashStorage<'_>) -> Result<Self, StoreError> {
        let mut buffer = [0u8; PARTITION_TABLE_MAX_LEN];
        let table =
            read_partition_table(flash, &mut buffer).map_err(|_| StoreError::NoPartition)?;

        let mut entry = None;
        for candidate in table.iter() {
            if candidate.label_as_str() == STORAGE_LABEL {
                entry = Some(candidate);
                break;
            }
        }
        entry
            .map(|entry| Self { entry })
            .ok_or(StoreError::NoPartition)
    }

    /// 返回最新的有效配置；新槽不通过记录或内容校验时回退到旧槽。
    /// OTA 后的旧配置只在内存迁移，以便回滚固件仍能读取原记录。
    pub fn load_config(&self, flash: &mut FlashStorage<'_>) -> Option<DeviceConfig> {
        let [a, b] = CONFIG_SLOTS.map(|base| self.read_slot(flash, base, CONFIG_MAX_BYTES));
        let newest_first = if a.as_ref().map(|slot| slot.seq) >= b.as_ref().map(|slot| slot.seq) {
            [a, b]
        } else {
            [b, a]
        };
        newest_first.into_iter().flatten().find_map(|slot| {
            let text = core::str::from_utf8(&slot.body).ok()?;
            DeviceConfig::from_stored_json(text).ok()
        })
    }

    /// 保存设备配置（写入另一个槽并递增序号）。
    pub fn save_config(
        &self,
        flash: &mut FlashStorage<'_>,
        config: &DeviceConfig,
    ) -> Result<(), StoreError> {
        let json = config.to_json().map_err(|_| StoreError::Json)?;
        if json.len() > CONFIG_MAX_BYTES {
            return Err(StoreError::TooLarge);
        }
        self.write_next(flash, &CONFIG_SLOTS, json.as_bytes())
    }

    /// 返回最后保存的热点开关；首次运行或两个槽均无有效记录时默认关闭。
    #[cfg(feature = "radio")]
    pub fn load_hotspot_enabled(&self, flash: &mut FlashStorage<'_>) -> bool {
        let [a, b] = HOTSPOT_SLOTS.map(|base| self.read_slot(flash, base, 1));
        let slots = if a.as_ref().map(|slot| slot.seq) >= b.as_ref().map(|slot| slot.seq) {
            [a, b]
        } else {
            [b, a]
        };
        slots
            .into_iter()
            .flatten()
            .find_map(|slot| match slot.body.as_slice() {
                [0] => Some(false),
                [1] => Some(true),
                _ => None,
            })
            .unwrap_or(false)
    }

    #[cfg(feature = "radio")]
    pub fn save_hotspot_enabled(
        &self,
        flash: &mut FlashStorage<'_>,
        enabled: bool,
    ) -> Result<(), StoreError> {
        self.write_next(flash, &HOTSPOT_SLOTS, &[u8::from(enabled)])
    }

    /// 读取加密配对的二进制密钥记录；只交给 BLE 安全管理器，不得输出到日志或协议。
    #[cfg(feature = "radio")]
    pub fn load_ble_bonds(
        &self,
        flash: &mut FlashStorage<'_>,
        max_bytes: usize,
    ) -> Option<Vec<u8>> {
        self.best_slot(flash, &BLE_BOND_SLOTS, max_bytes)
            .map(|slot| slot.body)
    }

    /// 复用双槽＋CRC 的写入策略；由无线层检查记录形状及大小。
    #[cfg(feature = "radio")]
    pub fn save_ble_bonds(
        &self,
        flash: &mut FlashStorage<'_>,
        bonds: &[u8],
    ) -> Result<(), StoreError> {
        self.write_next(flash, &BLE_BOND_SLOTS, bonds)
    }

    /// 取 CRC 通过的记录中序号最大的那条。
    fn best_slot(
        &self,
        flash: &mut FlashStorage<'_>,
        slots: &[u32; 2],
        max_body: usize,
    ) -> Option<SlotRecord> {
        let mut best: Option<SlotRecord> = None;
        for base in slots.iter().copied() {
            if let Some(record) = self.read_slot(flash, base, max_body) {
                best = match best {
                    Some(current) if current.seq >= record.seq => Some(current),
                    _ => Some(record),
                };
            }
        }
        best
    }

    /// 写另一个槽（序号 + 1）。
    fn write_next(
        &self,
        flash: &mut FlashStorage<'_>,
        slots: &[u32; 2],
        body: &[u8],
    ) -> Result<(), StoreError> {
        let a = self.read_slot(flash, slots[0], usize::MAX / 2);
        let b = self.read_slot(flash, slots[1], usize::MAX / 2);

        let (target, next_seq) = match (a, b) {
            (Some(a), Some(b)) => {
                if a.seq > b.seq {
                    (slots[1], a.seq.wrapping_add(1))
                } else {
                    (slots[0], b.seq.wrapping_add(1))
                }
            }
            (Some(a), None) => (slots[1], a.seq.wrapping_add(1)),
            (None, Some(b)) => (slots[0], b.seq.wrapping_add(1)),
            // 空分区：序号从 1 开始，0 留给"未写过"。
            (None, None) => (slots[0], 1),
        };

        self.write_slot(flash, target, next_seq, body)
    }

    /// 读一个槽；CRC、长度或序号非法都返回 `None`。
    fn read_slot(
        &self,
        flash: &mut FlashStorage<'_>,
        base: u32,
        max_body: usize,
    ) -> Option<SlotRecord> {
        let mut region = self.entry.as_flash_region(flash);

        let mut header = [0u8; RECORD_HEADER_LEN];
        region.read(base, &mut header).ok()?;

        let payload_len = u16::from_le_bytes([header[5], header[6]]) as usize;
        if payload_len < SEQ_LEN {
            return None;
        }
        let body_len = payload_len - SEQ_LEN;
        if body_len > max_body {
            return None;
        }

        let total = RECORD_HEADER_LEN + payload_len + RECORD_TRAILER_LEN;
        if total as u32 > SLOT_SIZE {
            return None;
        }

        let mut buffer = vec![0u8; total];
        region.read(base, &mut buffer).ok()?;

        // `decode_record` 校验 magic/version/长度/CRC，返回的正是 payload。
        let payload = core_store::decode_record(&buffer)?;
        if payload.len() != payload_len {
            return None;
        }

        let seq = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
        Some(SlotRecord {
            seq,
            body: payload[SEQ_LEN..].to_vec(),
        })
    }

    /// 写一个槽。`FlashStorage::write` 自带按扇区读-改-写与擦除，因此这里不需要预擦除。
    fn write_slot(
        &self,
        flash: &mut FlashStorage<'_>,
        base: u32,
        seq: u32,
        body: &[u8],
    ) -> Result<(), StoreError> {
        let total = RECORD_HEADER_LEN + SEQ_LEN + body.len() + RECORD_TRAILER_LEN;
        if total as u32 > SLOT_SIZE {
            return Err(StoreError::TooLarge);
        }

        let mut payload = Vec::with_capacity(SEQ_LEN + body.len());
        payload.extend_from_slice(&seq.to_le_bytes());
        payload.extend_from_slice(body);

        let record = core_store::encode_record(&payload);
        if record.len() as u32 > SLOT_SIZE {
            return Err(StoreError::TooLarge);
        }

        let mut region = self.entry.as_flash_region(flash);
        region
            .write(base, &record)
            .map_err(|_| StoreError::Storage)?;
        Ok(())
    }
}

/// 一个通过校验的槽。
struct SlotRecord {
    seq: u32,
    body: Vec<u8>,
}
