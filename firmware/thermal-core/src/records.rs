//! 运行记录（时间序列）的纯逻辑：槽位/采样点/检查点编解码、追加式写盘状态机、恢复与列表 JSON。
//!
//! 本模块不直接碰 flash：所有读写都通过 [`SlotFlash`] 抽象（`thermal-controller` 用
//! `esp-storage` 的 `write_nor` 编程语义实现）。因此**整条记录的生命周期都能在主机上测试**，
//! 包括掉电/写入中断后的恢复。
//!
//! # 存储布局（`storage` 分区）
//!
//! 运行记录使用两块空闲区共 **80 KiB**，划成 [`RECORD_SLOT_COUNT`] 个 8 KiB 槽位（环形）：
//!
//! ```text
//! 槽位 0、1 : 0x4000..0x8000（旧版路由器凭据槽，已回收；首次使用前整槽擦除）
//! 槽位 2..9 : 0x10000..0x20000（原空闲区）
//! ```
//!
//! 既有 config（0x0000/0x2000）、BLE bond（0x8000/0xA000）、热点开关（0xC000/0xE000）
//! 槽位与布局一字不动。回收区里的旧记录 magic 是 `"TCFG"`，与记录的 `"TRC1"` 不同，
//! 读取时天然被跳过；真正复用时先整槽擦除。
//!
//! 单槽内部分区（全部小端）：
//!
//! ```text
//! 0..32        身份头（magic "TRC1" | version u8 | 保留 | id u32 | startUptimeSec u32 | periodMs u32 | 保留）
//! 32..8032     采样区：1600 点 × 5 字节
//! 8032..8192   检查点日志：20 条 × 8 字节（追加式，写满 / 写空即止）
//! ```
//!
//! # 采样点（5 字节，时间戳隐式）
//!
//! | 偏移 | 类型 | 含义 |
//! | ---: | --- | --- |
//! | 0 | `i8` | 温度整数 °C；`-128` = 无效 |
//! | 1..3 | `u16` | fan_a RPM；`0xFFFF` = 无效 |
//! | 3..5 | `u16` | fan_b RPM；`0xFFFF` = 无效 |
//!
//! 第 `i` 个点的时间 = `i × periodMs / 1000` 秒。每槽 `1600` 点 ≈ 80 分钟 @3 s，
//! 10 槽共 `16000` 点 ≈ **13.3 小时**。
//!
//! # 为什么用「追加式检查点」而不是每次重写头部
//!
//! flash 擦除的单位是整个 4 KiB 扇区。若每次落盘都改头部里的 count/crc，就得反复擦写
//! 头部所在扇区（该扇区还装着前 800 多个采样点）。本设计把一个槽的**身份头写一次**
//! （记录开始时整槽擦除后编程），之后 count/crc 以 8 字节检查点**追加**到槽尾日志区：
//! 只编程、不擦除。一次记录的生命周期里每个槽只擦除一次。
//!
//! 掉电语义：写入顺序是「先数据、后检查点」，检查点记录 `(count, crc32)`。掉电最多丢
//! 失最近一次检查点之后的采样（RAM 缓冲 + 已编程但未记检查点的数据）；恢复时从最后一条
//! CRC 校验通过的检查点重建。检查点自身写坏时回退到上一条。

use alloc::string::String;

use serde::Serialize;

use crate::store::{Crc32, crc32};

/// 槽位魔数（flash 身份头与 HTTP 二进制头共用）。
pub const RECORD_MAGIC: [u8; 4] = *b"TRC1";
/// 槽位格式版本。
pub const RECORD_VERSION: u8 = 1;
/// 槽位数量（环形）。
pub const RECORD_SLOT_COUNT: usize = 10;
/// 单槽字节数（2 个 4 KiB 扇区）。
pub const RECORD_SLOT_BYTES: u32 = 8192;
/// 槽内身份头字节数。
pub const RECORD_SLOT_HEADER_BYTES: usize = 32;
/// 单个采样点字节数。
pub const RECORD_SAMPLE_BYTES: usize = 5;
/// 采样周期（毫秒）：3 秒。
pub const RECORD_PERIOD_MS: u32 = 3_000;
/// 槽内采样区字节数：`8192 - 32 - 160`。
pub const RECORD_DATA_BYTES: u32 = 8000;
/// 单槽可容纳的采样点数：`8000 / 5`，且按 4 点一组对齐。
pub const RECORD_SLOT_SAMPLES: u32 = 1600;
/// 检查点日志在槽内的起始偏移。
pub const RECORD_JOURNAL_OFFSET: u32 = RECORD_SLOT_HEADER_BYTES as u32 + RECORD_DATA_BYTES;
/// 检查点日志字节数。
pub const RECORD_JOURNAL_BYTES: u32 = 160;
/// 单条检查点字节数。
pub const RECORD_CHECKPOINT_BYTES: usize = 8;
/// 检查点日志可容纳的检查点条数。
pub const RECORD_JOURNAL_RECORDS: u32 = RECORD_JOURNAL_BYTES / RECORD_CHECKPOINT_BYTES as u32;
/// 落盘阈值：每 100 点（300 s = 5 分钟）追加一次数据 + 检查点。
pub const RECORD_FLUSH_SAMPLES: u32 = 100;
/// 落盘时间阈值（毫秒）。
pub const RECORD_FLUSH_MS: u64 = 300_000;
/// 页缓冲字节数：`100 × 5`。
pub const RECORD_FLUSH_BYTES: usize = (RECORD_FLUSH_SAMPLES as usize) * RECORD_SAMPLE_BYTES;
/// 无效温度哨兵。
pub const RECORD_TEMP_INVALID: i8 = i8::MIN;
/// 无效转速哨兵。
pub const RECORD_RPM_INVALID: u16 = u16::MAX;
/// 旧版路由器凭据槽区（2 个槽位）的起始偏移。
pub const RECORD_REGION_A_OFFSET: u32 = 0x4000;
/// 原空闲区（8 个槽位）的起始偏移。
pub const RECORD_REGION_B_OFFSET: u32 = 0x1_0000;
/// 运行记录列表 JSON 的字节上限。
pub const RECORDS_JSON_MAX_BYTES: usize = 1536;
/// 全部槽位可保存的采样点总数。
pub const RECORD_TOTAL_SAMPLES: u32 = RECORD_SLOT_COUNT as u32 * RECORD_SLOT_SAMPLES;
/// 全部槽位覆盖的总时长（秒，3 s/点）。
pub const RECORD_TOTAL_SECONDS: u32 = RECORD_TOTAL_SAMPLES * (RECORD_PERIOD_MS / 1000);

/// 第 `index` 个槽位在 `storage` 分区内的起始偏移（环形顺序）。
pub const fn slot_offset(index: usize) -> u32 {
    if index < 2 {
        RECORD_REGION_A_OFFSET + index as u32 * RECORD_SLOT_BYTES
    } else {
        RECORD_REGION_B_OFFSET + (index as u32 - 2) * RECORD_SLOT_BYTES
    }
}

/// 第 `index` 个采样点在槽内的字节偏移。
pub const fn sample_offset(index: u32) -> u32 {
    RECORD_SLOT_HEADER_BYTES as u32 + index * RECORD_SAMPLE_BYTES as u32
}

/// 4 字节对齐的字节缓冲：`write_nor` 要求源缓冲区按字对齐，否则会退回 4 KiB 栈拷贝。
#[repr(C, align(4))]
pub struct AlignedBuffer<const N: usize> {
    bytes: [u8; N],
}

impl<const N: usize> AlignedBuffer<N> {
    /// 全 0 缓冲。
    pub const fn new() -> Self {
        Self { bytes: [0u8; N] }
    }

    /// 只读视图。
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    /// 可写视图。
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.bytes
    }
}

impl<const N: usize> Default for AlignedBuffer<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// 一个采样点（5 字节落盘格式，时间戳由点序号隐式给出）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sample {
    /// 温度整数 °C；[`RECORD_TEMP_INVALID`] 表示探头无效。
    pub temp_c: i8,
    /// fan_a 转速；[`RECORD_RPM_INVALID`] 表示无效。
    pub rpm_a: u16,
    /// fan_b 转速；[`RECORD_RPM_INVALID`] 表示无效。
    pub rpm_b: u16,
}

impl Sample {
    /// 全部字段无效的采样点。
    pub const INVALID: Self = Self {
        temp_c: RECORD_TEMP_INVALID,
        rpm_a: RECORD_RPM_INVALID,
        rpm_b: RECORD_RPM_INVALID,
    };

    /// 编码为 5 字节（小端）。
    pub fn encode(&self) -> [u8; RECORD_SAMPLE_BYTES] {
        let mut out = [0u8; RECORD_SAMPLE_BYTES];
        out[0] = self.temp_c as u8;
        out[1..3].copy_from_slice(&self.rpm_a.to_le_bytes());
        out[3..5].copy_from_slice(&self.rpm_b.to_le_bytes());
        out
    }

    /// 解码 5 字节；长度不符返回 `None`。
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != RECORD_SAMPLE_BYTES {
            return None;
        }
        Some(Self {
            temp_c: bytes[0] as i8,
            rpm_a: u16::from_le_bytes([bytes[1], bytes[2]]),
            rpm_b: u16::from_le_bytes([bytes[3], bytes[4]]),
        })
    }
}

/// 一次 tick 的同步读数（采样点输入）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SampleInput {
    /// 温度（°C）；`None` = 探头无效。
    pub temperature_c: Option<f32>,
    /// fan_a 转速；`None` 或 0 = 无有效测速。
    pub rpm_a: Option<u32>,
    /// fan_b 转速；`None` 或 0 = 无有效测速。
    pub rpm_b: Option<u32>,
}

/// 把一次 tick 读数转成落盘采样点：温度四舍五入到整数 °C 并 clamp 到 -127..127，
/// 无效写 `-128`；转速无效写 `0xFFFF`。
pub fn sample_from_input(input: &SampleInput) -> Sample {
    Sample {
        temp_c: temperature_celsius(input.temperature_c),
        rpm_a: rpm_field(input.rpm_a),
        rpm_b: rpm_field(input.rpm_b),
    }
}

/// °C 浮点 → 整数 °C（四舍五入，非有限值/无效写哨兵）。
fn temperature_celsius(temperature_c: Option<f32>) -> i8 {
    let Some(temperature) = temperature_c.filter(|value| value.is_finite()) else {
        return RECORD_TEMP_INVALID;
    };
    // 不用 `f32::round`（`core` 不提供）：正负各自加/减 0.5 后向零取整。
    let rounded = if temperature >= 0.0 {
        (temperature + 0.5) as i32
    } else {
        (temperature - 0.5) as i32
    };
    let clamped = if rounded < -127 {
        -127
    } else if rounded > 127 {
        127
    } else {
        rounded
    };
    clamped as i8
}

/// 转速 → `u16`；无效/0 写哨兵，超大值饱和到 `0xFFFE`。
fn rpm_field(rpm: Option<u32>) -> u16 {
    match rpm {
        Some(value) if value > 0 => value.min(u32::from(RECORD_RPM_INVALID) - 1) as u16,
        _ => RECORD_RPM_INVALID,
    }
}

/// 槽位身份头（槽起始 32 字节，写入一次，之后不再修改）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotHeader {
    /// 单调递增的记录 id。
    pub id: u32,
    /// 记录开始时的设备 uptime（秒，参考值）。
    pub start_uptime_sec: u32,
    /// 采样周期（毫秒）。
    pub period_ms: u32,
}

impl SlotHeader {
    /// 编码为槽内 32 字节身份头（保留字节写 0）。
    pub fn encode(&self) -> [u8; RECORD_SLOT_HEADER_BYTES] {
        let mut out = [0u8; RECORD_SLOT_HEADER_BYTES];
        out[0..4].copy_from_slice(&RECORD_MAGIC);
        out[4] = RECORD_VERSION;
        out[8..12].copy_from_slice(&self.id.to_le_bytes());
        out[12..16].copy_from_slice(&self.start_uptime_sec.to_le_bytes());
        out[16..20].copy_from_slice(&self.period_ms.to_le_bytes());
        out
    }

    /// 解码身份头：magic/version/周期/id 任一不符返回 `None`（不 panic）。
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != RECORD_SLOT_HEADER_BYTES {
            return None;
        }
        if bytes[0..4] != RECORD_MAGIC || bytes[4] != RECORD_VERSION {
            return None;
        }
        let header = Self {
            id: u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            start_uptime_sec: u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
            period_ms: u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
        };
        // `period_ms` 作为格式指纹：与当前固件不一致的旧/损坏槽一律跳过。
        if header.id == 0 || header.id == u32::MAX || header.period_ms != RECORD_PERIOD_MS {
            return None;
        }
        Some(header)
    }
}

/// 一条追加式检查点（8 字节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checkpoint {
    /// 已落盘采样点数。
    pub count: u32,
    /// 记录是否已结束（风扇停止 / 槽满）。
    pub closed: bool,
    /// 前 `count` 个采样字节的 CRC-32。
    pub crc32: u32,
}

impl Checkpoint {
    /// 编码为 8 字节：`count u16 | flags u8 | 保留 0 | crc32 u32`。
    pub fn encode(&self) -> [u8; RECORD_CHECKPOINT_BYTES] {
        let mut out = [0u8; RECORD_CHECKPOINT_BYTES];
        out[0..2].copy_from_slice(&(self.count as u16).to_le_bytes());
        out[2] = u8::from(self.closed);
        out[4..8].copy_from_slice(&self.crc32.to_le_bytes());
        out
    }

    /// 解码检查点：长度/计数越界/未知标志位视为无效（擦除态 `0xFF` 自然无效）。
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != RECORD_CHECKPOINT_BYTES {
            return None;
        }
        let count = u32::from(u16::from_le_bytes([bytes[0], bytes[1]]));
        if count > RECORD_SLOT_SAMPLES {
            return None;
        }
        let flags = bytes[2];
        if flags & !0x01 != 0 || bytes[3] != 0 {
            return None;
        }
        Some(Self {
            count,
            closed: flags & 0x01 != 0,
            crc32: u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        })
    }
}

/// 扫描检查点日志：返回结构合法的连续前缀。遇到擦除态/非法记录/回退的 count 即停止；
/// 遇到 `closed` 检查点后不再继续（记录结束）。
pub fn scan_journal(journal: &[u8]) -> heapless::Vec<Checkpoint, { RECORD_JOURNAL_RECORDS as usize }> {
    let mut out: heapless::Vec<Checkpoint, { RECORD_JOURNAL_RECORDS as usize }> =
        heapless::Vec::new();
    for chunk in journal.chunks_exact(RECORD_CHECKPOINT_BYTES) {
        let Some(checkpoint) = Checkpoint::decode(chunk) else {
            break;
        };
        if let Some(last) = out.last() {
            if checkpoint.count < last.count {
                break;
            }
        }
        if out.push(checkpoint).is_err() {
            break;
        }
        if checkpoint.closed {
            break;
        }
    }
    out
}

/// 一条已恢复（或正在写入）的记录。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordInfo {
    /// 槽位下标。
    pub slot: usize,
    /// 槽位身份头。
    pub header: SlotHeader,
    /// 已落盘的采样点数。
    pub count: u32,
    /// 已落盘采样字节的 CRC-32。
    pub crc32: u32,
    /// 记录是否已结束（风扇停止 / 槽满）。
    pub closed: bool,
}

impl RecordInfo {
    /// 记录占用的字节数（32 字节头 + 采样点），即 HTTP 响应体长度。
    pub fn payload_bytes(&self) -> u32 {
        RECORD_SLOT_HEADER_BYTES as u32 + self.count * RECORD_SAMPLE_BYTES as u32
    }

    /// `complete`：记录是否已结束。
    pub fn is_complete(&self) -> bool {
        self.closed
    }
}

/// 冻结到 `/api/v1/records/<id>` 响应头里的 32 字节二进制头部。
///
/// 与槽内身份头的区别：没有 `id`（由 URL 给出），并带 `sampleCount`（u32）与 `crc32`
/// （覆盖随后 `sampleCount × 5` 字节采样点）。
pub fn encode_wire_header(record: &RecordInfo) -> [u8; RECORD_SLOT_HEADER_BYTES] {
    let mut out = [0u8; RECORD_SLOT_HEADER_BYTES];
    out[0..4].copy_from_slice(&RECORD_MAGIC);
    out[4] = RECORD_VERSION;
    out[8..12].copy_from_slice(&record.header.start_uptime_sec.to_le_bytes());
    out[12..16].copy_from_slice(&record.header.period_ms.to_le_bytes());
    out[16..20].copy_from_slice(&record.count.to_le_bytes());
    out[20..24].copy_from_slice(&record.crc32.to_le_bytes());
    out
}

/// 解码 `/api/v1/records/<id>` 的 32 字节二进制头（供客户端/测试校验）。
pub fn decode_wire_header(bytes: &[u8]) -> Option<(u32, u32, u32, u32)> {
    if bytes.len() != RECORD_SLOT_HEADER_BYTES {
        return None;
    }
    if bytes[0..4] != RECORD_MAGIC || bytes[4] != RECORD_VERSION {
        return None;
    }
    let start = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let period = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
    let count = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let crc = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if count > RECORD_SLOT_SAMPLES {
        return None;
    }
    Some((start, period, count, crc))
}

/// 10 个槽位的记录表（`None` = 空槽/损坏槽）。
pub type SlotTable = [Option<RecordInfo>; RECORD_SLOT_COUNT];

/// 选择一条新记录要使用的槽位。
///
/// 1. 从 `last` 的下一个槽位开始按环形顺序找第一个空槽（新记录紧接上一槽）；
/// 2. 没有空槽时覆盖 id 最小（最旧）的记录。
pub fn choose_slot(table: &SlotTable, last: Option<usize>) -> Option<usize> {
    if let Some(last) = last {
        for step in 1..=RECORD_SLOT_COUNT {
            let index = (last + step) % RECORD_SLOT_COUNT;
            if table[index].is_none() {
                return Some(index);
            }
        }
    } else if let Some(index) = table.iter().position(Option::is_none) {
        return Some(index);
    }
    let mut oldest = None;
    let mut oldest_id = u32::MAX;
    for (index, record) in table.iter().enumerate() {
        let Some(record) = record else {
            continue;
        };
        if record.header.id < oldest_id {
            oldest_id = record.header.id;
            oldest = Some(index);
        }
    }
    oldest
}

/// 下一条记录应分配的 id：现存记录里最大 id + 1；没有记录时从 1 开始。
pub fn next_record_id(table: &SlotTable) -> u32 {
    let mut max = None;
    for record in table.iter().flatten() {
        max = Some(match max {
            Some(current) if current >= record.header.id => current,
            _ => record.header.id,
        });
    }
    match max {
        Some(id) => match id.checked_add(1) {
            Some(next) if next != 0 => next,
            _ => 1,
        },
        None => 1,
    }
}

/// 一次编程段（槽内偏移 + 长度）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProgramSegment {
    /// 槽内字节偏移。
    pub offset: u32,
    /// 字节数（4 的倍数）。
    pub length: usize,
}

/// 把「从第 `first_sample` 个点开始追加 `byte_len` 字节」拆成不跨 4 KiB 扇区的编程段。
///
/// 前提：`first_sample` 是 4 的倍数、`byte_len` 是 4 的倍数（`write_nor` 对齐要求）。
/// 不满足时返回空表（调用方视为错误，不 panic）。
pub fn plan_program(first_sample: u32, byte_len: usize) -> heapless::Vec<ProgramSegment, 2> {
    let mut out = heapless::Vec::new();
    if byte_len == 0 || byte_len % 4 != 0 || first_sample % 4 != 0 {
        return out;
    }
    let start = sample_offset(first_sample);
    let end = start + byte_len as u32;
    if end > RECORD_SLOT_HEADER_BYTES as u32 + RECORD_DATA_BYTES {
        return out;
    }
    // 槽内分区边界在 4096（首扇区结束）。
    if start < 4096 && end > 4096 {
        let first = (4096 - start) as usize;
        let _ = out.push(ProgramSegment {
            offset: start,
            length: first,
        });
        let _ = out.push(ProgramSegment {
            offset: 4096,
            length: byte_len - first,
        });
    } else {
        let _ = out.push(ProgramSegment {
            offset: start,
            length: byte_len,
        });
    }
    out
}

/// 记录逻辑用到的 flash 访问抽象。
///
/// 语义约定：
/// - [`SlotFlash::program`] 是 **NOR 编程**（只把 1 写成 0，不擦除）；目标区必须已擦除，
///   `offset`/`length` 必须是 4 的倍数（调用方用 [`plan_program`] 保证）。
/// - [`SlotFlash::erase_slot`] 擦除整个 8 KiB 槽位（两个扇区）。
/// - 所有方法返回 `false` 表示 flash 操作失败（调用方不得 panic）。
pub trait SlotFlash {
    /// 擦除整个槽位。
    fn erase_slot(&mut self, slot: usize) -> bool;
    /// 在槽内偏移处编程（不擦除）。
    fn program(&mut self, slot: usize, offset: u32, bytes: &[u8]) -> bool;
    /// 从槽内偏移处读取。
    fn read(&mut self, slot: usize, offset: u32, bytes: &mut [u8]) -> bool;
}

/// 写入/恢复错误（全部不 panic）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordError {
    /// flash 操作失败。
    Flash,
    /// 当前没有正在写入的记录。
    NotRecording,
    /// 检查点日志已满（记录会被提前关闭并另起一条）。
    JournalFull,
}

/// 一条正在写入的记录。
struct ActiveRecord {
    slot: usize,
    header: SlotHeader,
    flushed: u32,
    crc: Crc32,
}

/// 运行记录写入器：页缓冲、追加式数据/检查点、环形槽位管理、掉电恢复。
pub struct RecordWriter {
    table: SlotTable,
    active: Option<ActiveRecord>,
    /// 采样缓冲（4 字节对齐，可直接交给 `write_nor`）。
    buffer: AlignedBuffer<RECORD_FLUSH_BYTES>,
    /// 缓冲内采样点数。
    buffered: u32,
    /// 上次落盘时刻（控制循环的单调毫秒时钟）。
    last_flush_ms: u64,
    /// 上一条记录使用的槽位（新记录紧接其后）。
    last_slot: Option<usize>,
    /// 当前记录已写入的检查点条数。
    journal_used: u32,
}

impl RecordWriter {
    /// 空写入器（没有 `storage` 分区时使用，所有操作变为无操作/错误）。
    pub fn empty() -> Self {
        Self {
            table: [None; RECORD_SLOT_COUNT],
            active: None,
            buffer: AlignedBuffer::new(),
            buffered: 0,
            last_flush_ms: 0,
            last_slot: None,
            journal_used: 0,
        }
    }

    /// 开机扫描 10 个槽位：身份头合法、检查点结构合法、且 CRC 覆盖的数据完全一致才算有效。
    ///
    /// 掉电中断的记录保持 `closed = false`；`scan_journal` 会在检查点损坏时回退到上一条。
    pub fn load<F: SlotFlash>(flash: &mut F) -> Self {
        let mut writer = Self::empty();
        for slot in 0..RECORD_SLOT_COUNT {
            writer.table[slot] = recover_slot(flash, slot);
        }
        writer
    }

    /// 全部记录（新→旧）。
    pub fn records(&self) -> heapless::Vec<RecordInfo, RECORD_SLOT_COUNT> {
        let mut entries = [RecordInfo {
            slot: 0,
            header: SlotHeader {
                id: 0,
                start_uptime_sec: 0,
                period_ms: RECORD_PERIOD_MS,
            },
            count: 0,
            crc32: 0,
            closed: false,
        }; RECORD_SLOT_COUNT];
        let mut len = 0usize;
        for record in self.table.iter().flatten() {
            entries[len] = *record;
            len += 1;
        }
        for index in 1..len {
            let mut cursor = index;
            while cursor > 0 && entries[cursor - 1].header.id < entries[cursor].header.id {
                entries.swap(cursor - 1, cursor);
                cursor -= 1;
            }
        }
        let mut out = heapless::Vec::new();
        for record in entries.iter().take(len) {
            let _ = out.push(*record);
        }
        out
    }

    /// 按 id 查找记录。
    pub fn find(&self, id: u32) -> Option<RecordInfo> {
        self.table
            .iter()
            .flatten()
            .find(|record| record.header.id == id)
            .copied()
    }

    /// 是否有正在写入的记录。
    pub fn is_recording(&self) -> bool {
        self.active.is_some()
    }

    /// 当前记录的 id。
    pub fn active_id(&self) -> Option<u32> {
        self.active.as_ref().map(|active| active.header.id)
    }

    /// 开始一条新记录：选槽、整槽擦除、写身份头（之后该槽不再擦除）。
    pub fn begin<F: SlotFlash>(
        &mut self,
        flash: &mut F,
        uptime_sec: u32,
        now_ms: u64,
    ) -> Result<(), RecordError> {
        if self.active.is_some() {
            return Ok(());
        }
        let Some(slot) = choose_slot(&self.table, self.last_slot) else {
            return Err(RecordError::Flash);
        };
        // 被覆盖的槽从表中移除后再分配 id（保证 id 单调递增）。
        self.table[slot] = None;
        let header = SlotHeader {
            id: next_record_id(&self.table),
            start_uptime_sec: uptime_sec,
            period_ms: RECORD_PERIOD_MS,
        };
        if !flash.erase_slot(slot) {
            return Err(RecordError::Flash);
        }
        let mut raw = AlignedBuffer::<RECORD_SLOT_HEADER_BYTES>::new();
        raw.as_mut_slice().copy_from_slice(&header.encode());
        if !flash.program(slot, 0, raw.as_slice()) {
            return Err(RecordError::Flash);
        }
        self.table[slot] = Some(RecordInfo {
            slot,
            header,
            count: 0,
            crc32: 0,
            closed: false,
        });
        self.active = Some(ActiveRecord {
            slot,
            header,
            flushed: 0,
            crc: Crc32::new(),
        });
        self.buffered = 0;
        self.journal_used = 0;
        self.last_flush_ms = now_ms;
        Ok(())
    }

    /// 追加一个采样点；缓冲满或距上次落盘 ≥5 分钟时追加数据并写检查点。
    ///
    /// 落盘只编程、不擦除；槽写满时自动写「已结束」检查点并结束当前记录。
    pub fn push_sample<F: SlotFlash>(
        &mut self,
        flash: &mut F,
        input: SampleInput,
        now_ms: u64,
    ) -> Result<(), RecordError> {
        if self.active.is_none() {
            return Err(RecordError::NotRecording);
        }
        if self.buffered as usize * RECORD_SAMPLE_BYTES >= RECORD_FLUSH_BYTES {
            self.flush_data(flash, now_ms, false)?;
            if self.active.is_none() {
                // 槽刚好写满：本点属于刚结束的记录，已随落盘写入。
                return Ok(());
            }
        }
        let index = self.buffered as usize * RECORD_SAMPLE_BYTES;
        let sample = sample_from_input(&input);
        self.buffer.as_mut_slice()[index..index + RECORD_SAMPLE_BYTES]
            .copy_from_slice(&sample.encode());
        self.buffered += 1;

        let slot_full = self
            .active
            .as_ref()
            .is_some_and(|active| active.flushed + self.buffered >= RECORD_SLOT_SAMPLES);
        if self.buffered >= RECORD_FLUSH_SAMPLES || slot_full {
            // 槽刚好写满时也在这里落盘：落盘会写「已结束」检查点并结束当前记录。
            self.flush_data(flash, now_ms, false)?;
        } else if now_ms.saturating_sub(self.last_flush_ms) >= RECORD_FLUSH_MS {
            // 只把 4 点整数倍的数据编程下去（保持后续偏移 4 字节对齐），余数留在 RAM。
            self.flush_data(flash, now_ms, true)?;
        }
        Ok(())
    }

    /// 强制落盘（OTA 开始等事件；记录继续）：只落 4 点整数倍，余数留在 RAM。
    pub fn flush<F: SlotFlash>(&mut self, flash: &mut F, now_ms: u64) -> Result<(), RecordError> {
        if self.active.is_none() {
            return Ok(());
        }
        self.flush_data(flash, now_ms, true).map(|_| ())
    }

    /// 结束记录（风扇停止/重启前）：落盘全部剩余采样（含不足 4 点的尾数）并写「已结束」检查点。
    pub fn finish<F: SlotFlash>(&mut self, flash: &mut F, now_ms: u64) -> Result<(), RecordError> {
        if self.active.is_none() {
            return Ok(());
        }
        self.flush_data(flash, now_ms, false)?;
        if self.active.is_none() {
            // 槽满或检查点日志满，已在落盘过程中结束。
            return Ok(());
        }
        self.write_checkpoint(flash, true)
    }

    /// 从记录里读出一段已落盘采样字节，返回实际写入 `buf` 的字节数。
    pub fn read_samples<F: SlotFlash>(
        &self,
        flash: &mut F,
        id: u32,
        start_sample: u32,
        buf: &mut [u8],
    ) -> Option<usize> {
        let record = self.find(id)?;
        if start_sample >= record.count {
            return Some(0);
        }
        let remaining = (record.count - start_sample) as usize;
        let take = (buf.len() / RECORD_SAMPLE_BYTES).min(remaining);
        if take == 0 {
            return Some(0);
        }
        let bytes = take * RECORD_SAMPLE_BYTES;
        let offset = sample_offset(start_sample);
        flash
            .read(record.slot, offset, &mut buf[..bytes])
            .then_some(bytes)
    }

    /// 把缓冲里的数据编程进槽位，并追加一条检查点。
    ///
    /// 返回是否真的写了数据。`groups_only = false` 时把缓冲全部写下（不足 4 点的尾数用
    /// `0xFF` 补齐到 4 字节；仅用于记录结束，之后不会再追加）。
    fn flush_data<F: SlotFlash>(
        &mut self,
        flash: &mut F,
        now_ms: u64,
        groups_only: bool,
    ) -> Result<bool, RecordError> {
        let Some(active) = self.active.as_ref() else {
            return Err(RecordError::NotRecording);
        };
        let slot = active.slot;
        let first = active.flushed;
        let mut crc = active.crc;

        let mut samples = self.buffered;
        if groups_only {
            samples -= samples % 4;
        }
        if samples == 0 {
            return Ok(false);
        }
        let byte_len = samples as usize * RECORD_SAMPLE_BYTES;
        let padded = (byte_len + 3) & !3;
        for byte in &mut self.buffer.as_mut_slice()[byte_len..padded] {
            *byte = 0xFF;
        }
        let segments = plan_program(first, padded);
        if segments.is_empty() {
            return Err(RecordError::Flash);
        }
        let buffer_start = sample_offset(first) as usize;
        for segment in segments.iter() {
            let offset_in_buffer = (segment.offset as usize) - buffer_start;
            if !flash.program(
                slot,
                segment.offset,
                &self.buffer.as_slice()[offset_in_buffer..offset_in_buffer + segment.length],
            ) {
                return Err(RecordError::Flash);
            }
        }
        crc.update(&self.buffer.as_slice()[..byte_len]);

        let remaining = self.buffered - samples;
        if remaining > 0 {
            let source = byte_len..byte_len + remaining as usize * RECORD_SAMPLE_BYTES;
            self.buffer.as_mut_slice().copy_within(source, 0);
        }
        if let Some(active) = self.active.as_mut() {
            active.flushed += samples;
            active.crc = crc;
        }
        self.buffered = remaining;

        // 槽写满、或检查点日志只剩最后一条（必须留给「关闭」）时，本次落盘顺手结束记录。
        let full = first + samples >= RECORD_SLOT_SAMPLES;
        let close_now = full || self.journal_used + 2 > RECORD_JOURNAL_RECORDS;
        self.write_checkpoint(flash, close_now)?;
        self.last_flush_ms = now_ms;
        Ok(true)
    }

    /// 追加一条检查点记录（只编程，不擦除），并同步 RAM 里的记录表。
    fn write_checkpoint<F: SlotFlash>(
        &mut self,
        flash: &mut F,
        closed: bool,
    ) -> Result<(), RecordError> {
        let Some(active) = self.active.as_ref() else {
            return Err(RecordError::NotRecording);
        };
        if self.journal_used >= RECORD_JOURNAL_RECORDS {
            return Err(RecordError::JournalFull);
        }
        let checkpoint = Checkpoint {
            count: active.flushed,
            closed,
            crc32: active.crc.finalize(),
        };
        let mut raw = AlignedBuffer::<RECORD_CHECKPOINT_BYTES>::new();
        raw.as_mut_slice().copy_from_slice(&checkpoint.encode());
        let offset = RECORD_JOURNAL_OFFSET + self.journal_used * RECORD_CHECKPOINT_BYTES as u32;
        if !flash.program(active.slot, offset, raw.as_slice()) {
            return Err(RecordError::Flash);
        }
        self.journal_used += 1;
        let record = RecordInfo {
            slot: active.slot,
            header: active.header,
            count: checkpoint.count,
            crc32: checkpoint.crc32,
            closed,
        };
        self.table[record.slot] = Some(record);
        if closed {
            self.last_slot = Some(record.slot);
            self.active = None;
            self.buffered = 0;
        }
        Ok(())
    }
}

/// 恢复一个槽位：身份头 → 检查点日志 → 从最新检查点往回校验 CRC。
fn recover_slot<F: SlotFlash>(flash: &mut F, slot: usize) -> Option<RecordInfo> {
    let mut header_bytes = [0u8; RECORD_SLOT_HEADER_BYTES];
    if !flash.read(slot, 0, &mut header_bytes) {
        return None;
    }
    let header = SlotHeader::decode(&header_bytes)?;

    let mut journal = [0u8; RECORD_JOURNAL_BYTES as usize];
    if !flash.read(slot, RECORD_JOURNAL_OFFSET, &mut journal) {
        return None;
    }
    let checkpoints = scan_journal(&journal);
    let mut index = checkpoints.len();
    while index > 0 {
        index -= 1;
        let checkpoint = checkpoints[index];
        if verify_crc(flash, slot, checkpoint.count, checkpoint.crc32) {
            return Some(RecordInfo {
                slot,
                header,
                count: checkpoint.count,
                crc32: checkpoint.crc32,
                closed: checkpoint.closed,
            });
        }
    }
    None
}

/// 按检查点声明的长度读取采样区并重算 CRC，与记录值比较。
fn verify_crc<F: SlotFlash>(flash: &mut F, slot: usize, count: u32, expected: u32) -> bool {
    let mut crc = Crc32::new();
    let mut chunk = [0u8; 512];
    let mut offset = RECORD_SLOT_HEADER_BYTES as u32;
    let mut remaining = count * RECORD_SAMPLE_BYTES as u32;
    while remaining > 0 {
        let take = remaining.min(chunk.len() as u32) as usize;
        if !flash.read(slot, offset, &mut chunk[..take]) {
            return false;
        }
        crc.update(&chunk[..take]);
        remaining -= take as u32;
        offset += take as u32;
    }
    crc.finalize() == expected
}

/// 把记录元数据序列化为 `GET /api/v1/records` 的 JSON（按传入顺序输出，调用方负责新→旧）。
pub fn records_json(headers: &[RecordInfo]) -> Option<String> {
    let mut records = heapless::Vec::<RecordWire, RECORD_SLOT_COUNT>::new();
    for record in headers {
        records
            .push(RecordWire {
                id: record.header.id,
                start_uptime_sec: record.header.start_uptime_sec,
                period_ms: record.header.period_ms,
                samples: record.count,
                bytes: record.payload_bytes(),
                complete: record.is_complete(),
            })
            .ok()?;
    }
    let json = serde_json::to_string(&RecordsWire {
        schema_version: crate::SCHEMA_VERSION,
        sample_period_ms: RECORD_PERIOD_MS,
        capacity_samples: RECORD_SLOT_SAMPLES,
        records: records.as_slice(),
    })
    .ok()?;
    (json.len() <= RECORDS_JSON_MAX_BYTES).then_some(json)
}

/// 采样点字节的 CRC（便于测试/客户端）。
pub fn samples_crc32(samples: &[u8]) -> u32 {
    crc32(samples)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RecordsWire<'a> {
    schema_version: u32,
    sample_period_ms: u32,
    capacity_samples: u32,
    records: &'a [RecordWire],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RecordWire {
    id: u32,
    start_uptime_sec: u32,
    period_ms: u32,
    samples: u32,
    bytes: u32,
    complete: bool,
}
