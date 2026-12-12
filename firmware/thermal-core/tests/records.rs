//! 运行记录纯逻辑：格式、检查点日志、环形槽位、追加式写入与掉电恢复。

use std::vec::Vec;

use thermal_core::records::{
    choose_slot, decode_wire_header, encode_wire_header, next_record_id, plan_program,
    records_json, sample_from_input, sample_offset, scan_journal, slot_offset, Checkpoint,
    RecordInfo, RecordWriter, Sample, SampleInput, SlotFlash, SlotHeader, SlotTable,
    RECORD_DATA_BYTES, RECORD_JOURNAL_BYTES, RECORD_JOURNAL_OFFSET, RECORD_JOURNAL_RECORDS,
    RECORD_PERIOD_MS, RECORD_RPM_INVALID, RECORD_SAMPLE_BYTES, RECORD_SLOT_BYTES,
    RECORD_SLOT_COUNT, RECORD_SLOT_HEADER_BYTES, RECORD_SLOT_SAMPLES, RECORD_TEMP_INVALID,
    RECORD_TOTAL_SAMPLES, RECORD_TOTAL_SECONDS, RECORDS_JSON_MAX_BYTES,
};
use thermal_core::store::crc32;

// ---------------------------------------------------------------------------
// 假 flash：按 NOR 语义（编程只清位、擦除置 0xFF），可模拟掉电与撕裂写。
// ---------------------------------------------------------------------------

struct FakeFlash {
    slots: [[u8; RECORD_SLOT_BYTES as usize]; RECORD_SLOT_COUNT],
    /// 每个槽的擦除次数（验证"一条记录只擦一次"）。
    erase_count: [u32; RECORD_SLOT_COUNT],
    /// 已成功编程次数。
    program_calls: usize,
    /// 达到该次数后"掉电"：本次及之后所有 flash 操作都不生效。
    power_loss_after: Option<usize>,
    dead: bool,
}

impl FakeFlash {
    fn new() -> Self {
        Self {
            slots: [[0xFFu8; RECORD_SLOT_BYTES as usize]; RECORD_SLOT_COUNT],
            erase_count: [0; RECORD_SLOT_COUNT],
            program_calls: 0,
            power_loss_after: None,
            dead: false,
        }
    }

    /// 编程并按 NOR 语义与已有内容相与（只把 1 写成 0）。
    fn apply_program(&mut self, slot: usize, offset: u32, bytes: &[u8]) {
        for (index, byte) in bytes.iter().enumerate() {
            self.slots[slot][offset as usize + index] &= *byte;
        }
    }

    fn bytes(&self, slot: usize) -> &[u8; RECORD_SLOT_BYTES as usize] {
        &self.slots[slot]
    }
}

impl SlotFlash for FakeFlash {
    fn erase_slot(&mut self, slot: usize) -> bool {
        if self.dead || slot >= RECORD_SLOT_COUNT {
            return false;
        }
        self.slots[slot] = [0xFF; RECORD_SLOT_BYTES as usize];
        self.erase_count[slot] += 1;
        true
    }

    fn program(&mut self, slot: usize, offset: u32, bytes: &[u8]) -> bool {
        assert!(slot < RECORD_SLOT_COUNT);
        assert!(
            offset % 4 == 0 && bytes.len() % 4 == 0 && !bytes.is_empty(),
            "编程必须 4 字节对齐：offset={offset} len={}",
            bytes.len()
        );
        assert!(offset + bytes.len() as u32 <= RECORD_SLOT_BYTES);
        if let Some(limit) = self.power_loss_after {
            if self.program_calls >= limit {
                self.dead = true;
            }
        }
        if self.dead {
            return false;
        }
        self.program_calls += 1;
        self.apply_program(slot, offset, bytes);
        true
    }

    fn read(&mut self, slot: usize, offset: u32, bytes: &mut [u8]) -> bool {
        if slot >= RECORD_SLOT_COUNT || offset as usize + bytes.len() > RECORD_SLOT_BYTES as usize {
            return false;
        }
        bytes.copy_from_slice(
            &self.slots[slot][offset as usize..offset as usize + bytes.len()],
        );
        true
    }
}

// ---------------------------------------------------------------------------
// 小工具
// ---------------------------------------------------------------------------

fn input(index: u32) -> SampleInput {
    SampleInput {
        temperature_c: Some(20.0 + (index % 100) as f32 * 0.5),
        rpm_a: Some(1000 + index),
        rpm_b: some_odd(index),
    }
}

/// fan_b 每 3 个点才有一个有效测速，覆盖 0xFFFF 哨兵。
fn some_odd(index: u32) -> Option<u32> {
    if index % 3 == 0 {
        None
    } else {
        Some(900 + index)
    }
}

fn table(ids: &[(usize, u32)]) -> SlotTable {
    let mut table: SlotTable = [None; RECORD_SLOT_COUNT];
    for (slot, id) in ids {
        table[*slot] = Some(RecordInfo {
            slot: *slot,
            header: SlotHeader {
                id: *id,
                start_uptime_sec: id.wrapping_mul(10),
                period_ms: RECORD_PERIOD_MS,
            },
            count: 0,
            crc32: 0,
            closed: false,
        });
    }
    table
}

// ---------------------------------------------------------------------------
// 布局与容量
// ---------------------------------------------------------------------------

#[test]
fn ten_slots_cover_the_two_reclaimed_regions_without_touching_existing_slots() {
    assert_eq!(RECORD_SLOT_COUNT, 10);
    let offsets: Vec<u32> = (0..RECORD_SLOT_COUNT).map(slot_offset).collect();
    assert_eq!(offsets[0], 0x4000);
    assert_eq!(offsets[1], 0x6000);
    assert_eq!(offsets[2], 0x1_0000);
    assert_eq!(offsets[9], 0x1_E000);
    assert_eq!(offsets[1] + RECORD_SLOT_BYTES, 0x8000);
    assert_eq!(offsets[9] + RECORD_SLOT_BYTES, 0x2_0000);

    // 既有槽位：config 0x0000/0x2000、bond 0x8000/0xA000、hotspot 0xC000/0xE000。
    let existing = [0x0000u32, 0x2000, 0x8000, 0xA000, 0xC000, 0xE000];
    for offset in offsets {
        for existing in existing {
            let overlaps = offset < existing + 0x2000 && existing < offset + RECORD_SLOT_BYTES;
            assert!(!overlaps, "槽位 0x{offset:X} 与既有槽位 0x{existing:X} 重叠");
        }
    }
}

#[test]
fn slot_capacity_and_total_history_meet_the_13h_budget() {
    // 32 字节身份头 + 采样区 + 160 字节检查点日志 = 8 KiB。
    assert_eq!(
        RECORD_SLOT_HEADER_BYTES as u32 + RECORD_DATA_BYTES + RECORD_JOURNAL_BYTES,
        RECORD_SLOT_BYTES
    );
    assert_eq!(RECORD_JOURNAL_RECORDS, 20);
    assert_eq!(RECORD_DATA_BYTES, 8000);
    assert_eq!(RECORD_JOURNAL_OFFSET, 8032);
    // 采样区 8000 字节、5 字节/点、按 4 点一组对齐后取 1600 点。
    assert_eq!(
        RECORD_SLOT_SAMPLES,
        (RECORD_DATA_BYTES / (4 * RECORD_SAMPLE_BYTES as u32)) * 4
    );
    assert!(RECORD_SLOT_SAMPLES * RECORD_SAMPLE_BYTES as u32 <= RECORD_DATA_BYTES);
    assert_eq!(RECORD_SLOT_SAMPLES, 1600);
    assert_eq!(RECORD_TOTAL_SAMPLES, 16_000);
    // 3 秒/点：单条 80 分钟，10 槽 13.33 小时（≥12 小时目标）。
    assert_eq!(RECORD_PERIOD_MS, 3_000);
    assert_eq!(RECORD_TOTAL_SECONDS, 48_000);
    assert!(RECORD_TOTAL_SECONDS >= 12 * 3600);
}

// ---------------------------------------------------------------------------
// 采样点
// ---------------------------------------------------------------------------

#[test]
fn sample_round_trip_and_temperature_rounding() {
    let sample = Sample {
        temp_c: -12,
        rpm_a: 1234,
        rpm_b: RECORD_RPM_INVALID,
    };
    let bytes = sample.encode();
    assert_eq!(bytes.len(), RECORD_SAMPLE_BYTES);
    assert_eq!(bytes, [0xF4, 0xD2, 0x04, 0xFF, 0xFF]);
    assert_eq!(Sample::decode(&bytes), Some(sample));
    assert_eq!(Sample::decode(&bytes[..4]), None);
    assert_eq!(Sample::decode(&[0u8; 6]), None);

    // 温度四舍五入 + clamp；无效写 -128。
    let cases = [
        (Some(42.5), 43),
        (Some(42.4), 42),
        (Some(-0.4), 0),
        (Some(-0.6), -1),
        (Some(127.6), 127),
        (Some(-200.0), -127),
        (Some(200.0), 127),
        (None, RECORD_TEMP_INVALID),
        (Some(f32::NAN), RECORD_TEMP_INVALID),
        (Some(f32::INFINITY), RECORD_TEMP_INVALID),
    ];
    for (temperature, expected) in cases {
        let sample = sample_from_input(&SampleInput {
            temperature_c: temperature,
            rpm_a: None,
            rpm_b: None,
        });
        assert_eq!(sample.temp_c, expected, "温度 {temperature:?}");
        assert_eq!(sample.rpm_a, RECORD_RPM_INVALID);
        assert_eq!(sample.rpm_b, RECORD_RPM_INVALID);
    }

    // 转速：0/None 无效，超大值饱和到 0xFFFE。
    for (rpm, expected) in [
        (None, RECORD_RPM_INVALID),
        (Some(0), RECORD_RPM_INVALID),
        (Some(1), 1),
        (Some(65534), 65534),
        (Some(65535), 65534),
        (Some(u32::MAX), 65534),
    ] {
        let sample = sample_from_input(&SampleInput {
            temperature_c: Some(25.0),
            rpm_a: rpm,
            rpm_b: rpm,
        });
        assert_eq!(sample.rpm_a, expected);
        assert_eq!(sample.rpm_b, expected);
    }
}

// ---------------------------------------------------------------------------
// 身份头和检查点
// ---------------------------------------------------------------------------

#[test]
fn slot_header_round_trip_and_corruption_rejected() {
    let header = SlotHeader {
        id: 7,
        start_uptime_sec: 1234,
        period_ms: RECORD_PERIOD_MS,
    };
    let bytes = header.encode();
    assert_eq!(bytes.len(), 32);
    assert_eq!(&bytes[0..4], b"TRC1");
    assert_eq!(bytes[4], 1);
    assert_eq!(SlotHeader::decode(&bytes), Some(header));

    assert_eq!(SlotHeader::decode(&bytes[..31]), None);
    let mut corrupted = bytes;
    corrupted[0] = b'X';
    assert_eq!(SlotHeader::decode(&corrupted), None);
    let mut corrupted = bytes;
    corrupted[4] = 2;
    assert_eq!(SlotHeader::decode(&corrupted), None);
    // 周期是格式指纹：旧固件/损坏槽直接跳过。
    let mut corrupted = bytes;
    corrupted[16..20].copy_from_slice(&10_000u32.to_le_bytes());
    assert_eq!(SlotHeader::decode(&corrupted), None);
    // id 0 / 全 1 都不是合法记录。
    let mut corrupted = bytes;
    corrupted[8..12].copy_from_slice(&0u32.to_le_bytes());
    assert_eq!(SlotHeader::decode(&corrupted), None);
    let mut corrupted = bytes;
    corrupted[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(SlotHeader::decode(&corrupted), None);
}

#[test]
fn checkpoint_round_trip_and_erased_state_is_invalid() {
    let checkpoint = Checkpoint {
        count: 1592,
        closed: true,
        crc32: 0xDEAD_BEEF,
    };
    let bytes = checkpoint.encode();
    assert_eq!(bytes.len(), 8);
    assert_eq!(Checkpoint::decode(&bytes), Some(checkpoint));

    // 擦除态（全 0xFF）不是合法检查点。
    assert_eq!(Checkpoint::decode(&[0xFFu8; 8]), None);
    assert_eq!(Checkpoint::decode(&[]), None);

    // 计数越界、未知标志位都按损坏处理。
    let mut corrupted = bytes;
    corrupted[0..2].copy_from_slice(&2000u16.to_le_bytes());
    assert_eq!(Checkpoint::decode(&corrupted), None);
    let mut corrupted = bytes;
    corrupted[2] = 0x80;
    assert_eq!(Checkpoint::decode(&corrupted), None);
    let mut corrupted = bytes;
    corrupted[3] = 1;
    assert_eq!(Checkpoint::decode(&corrupted), None);
}

#[test]
fn journal_scan_returns_the_valid_prefix_only() {
    let cp = |count: u32, closed: bool| Checkpoint {
        count,
        closed,
        crc32: count,
    };
    let mut journal = [0xFFu8; RECORD_JOURNAL_BYTES as usize];
    journal[0..8].copy_from_slice(&cp(100, false).encode());
    journal[8..16].copy_from_slice(&cp(200, false).encode());
    assert_eq!(scan_journal(&journal).len(), 2, "擦除态处停止");

    // 计数回退 → 停止。
    let mut backwards = [0xFFu8; RECORD_JOURNAL_BYTES as usize];
    backwards[0..8].copy_from_slice(&cp(200, false).encode());
    backwards[8..16].copy_from_slice(&cp(100, false).encode());
    assert_eq!(scan_journal(&backwards).len(), 1);

    // closed 之后不再继续。
    let mut closed = [0xFFu8; RECORD_JOURNAL_BYTES as usize];
    closed[0..8].copy_from_slice(&cp(100, true).encode());
    closed[8..16].copy_from_slice(&cp(200, false).encode());
    let entries = scan_journal(&closed);
    assert_eq!(entries.len(), 1);
    assert!(entries[0].closed);

    // 撕裂的检查点（只写了前 2 字节，标志位仍是擦除态）无法解码 → 停止。
    let mut torn = [0xFFu8; RECORD_JOURNAL_BYTES as usize];
    torn[0..8].copy_from_slice(&cp(100, false).encode());
    torn[8..10].copy_from_slice(&cp(200, false).encode()[..2]);
    assert_eq!(scan_journal(&torn).len(), 1);
}

// ---------------------------------------------------------------------------
// HTTP 契约
// ---------------------------------------------------------------------------

#[test]
fn wire_header_round_trip_matches_the_http_contract() {
    let record = RecordInfo {
        slot: 3,
        header: SlotHeader {
            id: 9,
            start_uptime_sec: 77,
            period_ms: RECORD_PERIOD_MS,
        },
        count: 512,
        crc32: 0x0102_0304,
        closed: false,
    };
    let wire = encode_wire_header(&record);
    assert_eq!(wire.len(), 32);
    assert_eq!(&wire[0..4], b"TRC1");
    assert_eq!(wire[4], 1);
    assert_eq!(&wire[5..8], &[0, 0, 0]);
    assert_eq!(
        u32::from_le_bytes([wire[8], wire[9], wire[10], wire[11]]),
        77
    );
    assert_eq!(
        u32::from_le_bytes([wire[12], wire[13], wire[14], wire[15]]),
        RECORD_PERIOD_MS
    );
    assert_eq!(
        u32::from_le_bytes([wire[16], wire[17], wire[18], wire[19]]),
        512
    );
    assert_eq!(
        u32::from_le_bytes([wire[20], wire[21], wire[22], wire[23]]),
        0x0102_0304
    );
    assert_eq!(&wire[24..32], &[0u8; 8]);
    assert_eq!(
        decode_wire_header(&wire),
        Some((77, RECORD_PERIOD_MS, 512, 0x0102_0304))
    );
    assert_eq!(record.payload_bytes(), 32 + 512 * 5);
}

#[test]
fn records_json_matches_the_protocol_and_fits_the_budget() {
    let mut records = Vec::new();
    for id in (1..=10u32).rev() {
        let slot = (id as usize - 1) % RECORD_SLOT_COUNT;
        records.push(RecordInfo {
            slot,
            header: SlotHeader {
                id,
                start_uptime_sec: id * 100,
                period_ms: RECORD_PERIOD_MS,
            },
            count: if id == 10 { 512 } else { RECORD_SLOT_SAMPLES },
            crc32: 0,
            closed: id != 10,
        });
    }
    // 只允许 10 条（正好 10 个槽位）。
    let json = records_json(&records).expect("10 条记录必须能序列化");
    assert!(json.len() <= RECORDS_JSON_MAX_BYTES, "{} 字节", json.len());
    let value: serde_json::Value = serde_json::from_str(&json).expect("合法 JSON");
    assert_eq!(value["schemaVersion"], 1);
    assert_eq!(value["samplePeriodMs"], 3000);
    assert_eq!(value["capacitySamples"], RECORD_SLOT_SAMPLES);
    let list = value["records"].as_array().expect("records 数组");
    assert_eq!(list.len(), 10);
    assert_eq!(list[0]["id"], 10);
    assert_eq!(list[0]["samples"], 512);
    assert_eq!(list[0]["bytes"], 32 + 512 * 5);
    assert_eq!(list[0]["complete"], false);
    assert_eq!(list[1]["id"], 9);
    assert_eq!(list[1]["samples"], RECORD_SLOT_SAMPLES);
    assert_eq!(list[1]["bytes"], 32 + RECORD_SLOT_SAMPLES * 5);
    assert_eq!(list[1]["complete"], true);

    // 超过 10 条拒答。
    records.push(records[0]);
    assert_eq!(records_json(&records), None);
}

// ---------------------------------------------------------------------------
// 环形槽位
// ---------------------------------------------------------------------------

#[test]
fn choose_slot_prefers_the_next_slot_and_then_the_oldest() {
    let empty: SlotTable = [None; RECORD_SLOT_COUNT];
    assert_eq!(choose_slot(&empty, None), Some(0));
    assert_eq!(choose_slot(&empty, Some(9)), Some(0), "环形回绕");

    // 0/1/2 已占用：从 1 之后的空槽开始。
    let partial = table(&[(0, 5), (1, 6), (2, 7)]);
    assert_eq!(choose_slot(&partial, Some(1)), Some(3));
    // 从 9 之后：0/1/2 占用，返回 3。
    assert_eq!(choose_slot(&partial, Some(9)), Some(3));

    // 10 个槽全满：覆盖 id 最小（最旧）的槽 4。
    let all: Vec<(usize, u32)> = (0..RECORD_SLOT_COUNT)
        .map(|slot| (slot, if slot == 4 { 1 } else { slot as u32 + 10 }))
        .collect();
    let full = table(&all);
    assert_eq!(choose_slot(&full, Some(3)), Some(4));
}

#[test]
fn record_ids_are_monotonic_across_restarts_and_wrap_safely() {
    let empty: SlotTable = [None; RECORD_SLOT_COUNT];
    assert_eq!(next_record_id(&empty), 1);
    assert_eq!(next_record_id(&table(&[(0, 4), (1, 5), (2, 6)])), 7);
    assert_eq!(next_record_id(&table(&[(0, u32::MAX)])), 1);
}

#[test]
fn program_plan_is_aligned_and_never_crosses_the_sector() {
    // 数据区内任意位置：起点 32 + 5×4k，长度 4 的倍数。
    let segments = plan_program(0, 500);
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].offset, 32);
    assert_eq!(segments[0].length, 500);

    // 跨 4 KiB 边界（第 812 点开始：32 + 4060 = 4092，再写 40 字节）。
    let segments = plan_program(812, 40);
    assert_eq!(segments.len(), 2);
    assert_eq!(segments[0].offset, 4092);
    assert_eq!(segments[0].length, 4);
    assert_eq!(segments[1].offset, 4096);
    assert_eq!(segments[1].length, 36);
    for segment in segments.iter() {
        assert_eq!(segment.offset % 4, 0);
        assert_eq!(segment.length % 4, 0);
        assert!(segment.offset + segment.length as u32 <= 4096 || segment.offset >= 4096);
    }

    // 非对齐或越界输入返回空（调用方按失败处理，不 panic）。
    assert!(plan_program(1, 40).is_empty());
    assert!(plan_program(0, 42).is_empty());
    assert!(plan_program(0, 0).is_empty());
    assert!(plan_program(RECORD_SLOT_SAMPLES - 4, 40).is_empty());
}

// ---------------------------------------------------------------------------
// 写入器生命周期（追加式、掉电恢复、环形）
// ---------------------------------------------------------------------------

#[test]
fn writer_writes_header_once_and_checkpoints_append_only() {
    let mut flash = FakeFlash::new();
    let mut writer = RecordWriter::load(&mut flash);
    assert!(writer.records().is_empty());

    writer.begin(&mut flash, 100, 0).expect("开始记录");
    assert!(writer.is_recording());
    // 身份头写入，槽 0 擦除一次。
    assert_eq!(flash.erase_count[0], 1);
    assert_eq!(&flash.bytes(0)[0..4], b"TRC1");

    // 100 点：第 100 点触发一次落盘，追加 1 条检查点；整个记录只擦一次。
    for index in 0..100 {
        writer
            .push_sample(&mut flash, input(index), 3_000 * (index as u64 + 1))
            .expect("采样");
    }
    assert_eq!(flash.erase_count[0], 1, "落盘不得反复擦除扇区");
    let record = writer.records()[0];
    assert_eq!(record.count, 100);
    assert!(!record.closed);

    // 检查点日志恰有一条记录，CRC 覆盖前 100 点。
    let journal = &flash.bytes(0)[RECORD_JOURNAL_OFFSET as usize
        ..(RECORD_JOURNAL_OFFSET + RECORD_JOURNAL_BYTES) as usize];
    let checkpoints = scan_journal(journal);
    assert_eq!(checkpoints.len(), 1);
    assert_eq!(checkpoints[0].count, 100);
    let mut expected = Vec::new();
    for index in 0..100 {
        expected.extend_from_slice(&sample_from_input(&input(index)).encode());
    }
    assert_eq!(checkpoints[0].crc32, crc32(&expected));
    assert_eq!(record.crc32, crc32(&expected));
    assert_eq!(
        &flash.bytes(0)[sample_offset(0) as usize
            ..sample_offset(0) as usize + expected.len()],
        expected.as_slice()
    );
}

#[test]
fn power_loss_loses_at_most_the_last_batch() {
    let mut flash = FakeFlash::new();
    let mut writer = RecordWriter::load(&mut flash);
    writer.begin(&mut flash, 0, 0).expect("开始记录");
    // 250 点：100/200 各落盘一次，最后 50 点还在 RAM。
    for index in 0..250 {
        writer
            .push_sample(&mut flash, input(index), 1)
            .expect("采样");
    }
    // 模拟重启：重新扫描。
    let recovered = RecordWriter::load(&mut flash);
    let records = recovered.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].count, 200, "掉电只丢最后一次落盘之后的点");
    assert!(!records[0].closed);
}

#[test]
fn corrupt_or_missing_checkpoint_falls_back_to_the_previous_one() {
    let mut flash = FakeFlash::new();
    let mut writer = RecordWriter::load(&mut flash);
    writer.begin(&mut flash, 0, 0).expect("开始记录");
    for index in 0..100 {
        writer.push_sample(&mut flash, input(index), 1).expect("采样");
    }
    for index in 100..200 {
        writer.push_sample(&mut flash, input(index), 1).expect("采样");
    }
    // 模拟写第二条检查点时掉电：只写了 count/flags 半个字，CRC 仍是擦除态。
    let second = RECORD_JOURNAL_OFFSET as usize + 8;
    for byte in &mut flash.slots[0][second + 4..second + 8] {
        *byte = 0xFF;
    }
    let recovered = RecordWriter::load(&mut flash);
    assert_eq!(recovered.records()[0].count, 100);

    // 数据区被破坏 → CRC 不符 → 回退到上一条。
    flash.slots[0][sample_offset(100) as usize] ^= 0x01;
    let recovered = RecordWriter::load(&mut flash);
    assert_eq!(recovered.records().len(), 1);
}

#[test]
fn power_loss_during_a_flush_keeps_the_previous_checkpoint() {
    let mut flash = FakeFlash::new();
    let mut writer = RecordWriter::load(&mut flash);
    writer.begin(&mut flash, 0, 0).expect("开始记录");
    for index in 0..100 {
        writer.push_sample(&mut flash, input(index), 1).expect("采样");
    }
    assert_eq!(writer.records()[0].count, 100);

    // 下一批 100 点：把掉电点设在编程之前 → 数据与检查点都写不进去。
    flash.power_loss_after = Some(flash.program_calls);
    for index in 100..200 {
        let _ = writer.push_sample(&mut flash, input(index), 1);
    }
    let recovered = RecordWriter::load(&mut flash);
    let records = recovered.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].count, 100, "掉电不得破坏已落盘的数据");
    assert!(!records[0].closed);
}

#[test]
fn finish_flushes_the_tail_and_marks_the_record_complete() {
    let mut flash = FakeFlash::new();
    let mut writer = RecordWriter::load(&mut flash);
    writer.begin(&mut flash, 500, 0).expect("开始记录");
    // 42 个点（不足 100，未触发缓冲满）：结束时必须全部落盘。
    for index in 0..42 {
        writer.push_sample(&mut flash, input(index), 1).expect("采样");
    }
    writer.finish(&mut flash, 1_000).expect("结束记录");
    assert!(!writer.is_recording());
    let records = writer.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].count, 42);
    assert!(records[0].closed);
    assert!(records[0].is_complete());

    // 重启后仍然是完整记录，且尾部数据完整。
    let recovered = RecordWriter::load(&mut flash);
    let record = recovered.records()[0];
    assert_eq!(record.count, 42);
    assert!(record.closed);
    let mut samples = Vec::new();
    for index in 0..42 {
        samples.extend_from_slice(&sample_from_input(&input(index)).encode());
    }
    let mut buffer = vec![0u8; samples.len()];
    let read = recovered
        .read_samples(&mut flash, record.header.id, 0, &mut buffer)
        .expect("读取采样");
    assert_eq!(read, samples.len());
    assert_eq!(buffer, samples);
    assert_eq!(record.crc32, crc32(&samples));
}

#[test]
fn full_slot_closes_the_record_and_the_next_one_continues_ring_order() {
    let mut flash = FakeFlash::new();
    let mut writer = RecordWriter::load(&mut flash);
    writer.begin(&mut flash, 0, 0).expect("开始记录");
    for index in 0..RECORD_SLOT_SAMPLES {
        writer.push_sample(&mut flash, input(index), 1).expect("采样");
    }
    assert!(!writer.is_recording(), "槽写满后当前记录结束");
    let first = writer.records()[0];
    assert_eq!(first.count, RECORD_SLOT_SAMPLES);
    assert!(first.closed);
    assert_eq!(flash.erase_count[0], 1);

    // 风扇仍在工作 → 紧接一条新记录（新 id、下一个槽）。
    writer.begin(&mut flash, 5_000, 2).expect("开始记录");
    assert!(writer.is_recording());
    let records = writer.records();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].header.id, 2, "新记录 id 单调递增");
    assert_eq!(records[1].header.id, 1);
    assert_eq!(records[1].slot, 0);
    assert_eq!(records[0].slot, 1);
    assert_eq!(flash.erase_count[1], 1);
}

#[test]
fn ten_full_slots_overwrite_the_oldest_record() {
    let mut flash = FakeFlash::new();
    let mut writer = RecordWriter::load(&mut flash);
    // 填满 10 个槽（每条只写 4 点就结束，快速覆盖槽位轮转）。
    for round in 0..RECORD_SLOT_COUNT {
        writer.begin(&mut flash, round as u32 * 10, 0).expect("开始记录");
        for index in 0..4 {
            writer.push_sample(&mut flash, input(index), 1).expect("采样");
        }
        writer.finish(&mut flash, 2).expect("结束记录");
    }
    let records = writer.records();
    assert_eq!(records.len(), RECORD_SLOT_COUNT);
    let ids: Vec<u32> = records.iter().map(|record| record.header.id).collect();
    assert_eq!(ids, vec![10, 9, 8, 7, 6, 5, 4, 3, 2, 1]);
    assert_eq!(flash.erase_count[0], 1);

    // 第 11 条：从 last_slot 之后已无空槽 → 覆盖最旧的 id=1（槽 0）。
    writer.begin(&mut flash, 100, 0).expect("开始记录");
    let records = writer.records();
    assert_eq!(records.len(), RECORD_SLOT_COUNT);
    assert_eq!(records[0].header.id, 11);
    assert_eq!(records[0].slot, 0);
    assert_eq!(records.last().map(|record| record.header.id), Some(2));
    assert_eq!(flash.erase_count[0], 2, "复用槽位时只多擦一次");
}

#[test]
fn journal_limit_closes_the_record_before_overflow() {
    let mut flash = FakeFlash::new();
    let mut writer = RecordWriter::load(&mut flash);
    writer.begin(&mut flash, 0, 0).expect("开始记录");
    // 反复"4 点 + 强制落盘"，把检查点日志逼到上限。
    let mut rounds = 0u32;
    while writer.is_recording() && rounds < 100 {
        for index in 0..4 {
            writer
                .push_sample(&mut flash, input(rounds * 4 + index), 3_000 * (rounds as u64 + 1))
                .expect("采样");
        }
        writer.flush(&mut flash, 3_000 * (rounds as u64 + 1)).expect("落盘");
        rounds += 1;
    }
    assert!(!writer.is_recording(), "日志满之前必须结束记录，不能写越界");
    let record = writer.records()[0];
    assert!(record.closed);
    // 检查点条数不超过日志容量，最后一条是 closed。
    let journal = &flash.bytes(0)[RECORD_JOURNAL_OFFSET as usize
        ..(RECORD_JOURNAL_OFFSET + RECORD_JOURNAL_BYTES) as usize];
    let checkpoints = scan_journal(journal);
    assert!(checkpoints.len() as u32 <= RECORD_JOURNAL_RECORDS);
    assert!(checkpoints.last().map(|cp| cp.closed).unwrap_or(false));

    // 重启后仍能恢复这条记录。
    let recovered = RecordWriter::load(&mut flash);
    assert_eq!(recovered.records().len(), 1);
    assert!(recovered.records()[0].closed);
}

#[test]
fn empty_writer_is_safe_without_storage() {
    let writer = RecordWriter::empty();
    assert!(writer.records().is_empty());
    assert!(!writer.is_recording());
    assert_eq!(writer.find(1), None);
    assert_eq!(writer.active_id(), None);
}

#[test]
fn torn_data_write_without_checkpoint_is_ignored_on_recovery() {
    let mut flash = FakeFlash::new();
    let mut writer = RecordWriter::load(&mut flash);
    writer.begin(&mut flash, 0, 0).expect("开始记录");
    for index in 0..100 {
        writer.push_sample(&mut flash, input(index), 1).expect("采样");
    }
    // 模拟"数据已编程、检查点未写"：直接把 50 点写到数据区（补齐到 4 字节）。
    let mut extra = Vec::new();
    for index in 100..150 {
        extra.extend_from_slice(&sample_from_input(&input(index)).encode());
    }
    extra.resize((extra.len() + 3) & !3, 0xFF);
    flash.apply_program(0, 32 + 100 * 5, &extra);

    let recovered = RecordWriter::load(&mut flash);
    assert_eq!(
        recovered.records()[0].count,
        100,
        "没有检查点覆盖的数据不得被当作有效记录"
    );
}

#[test]
fn arbitrary_bytes_never_panic_the_decoders() {
    for length in 0..=40usize {
        let bytes = vec![0xA5u8; length];
        assert_eq!(SlotHeader::decode(&bytes), None);
        assert!(Checkpoint::decode(&bytes).is_none());
        assert_eq!(
            Sample::decode(&bytes).is_some(),
            length == RECORD_SAMPLE_BYTES
        );
        assert_eq!(decode_wire_header(&bytes), None);
    }
    // 全 0xFF 的槽/日志：按空槽处理。
    let mut flash = FakeFlash::new();
    assert!(RecordWriter::load(&mut flash).records().is_empty());
}
