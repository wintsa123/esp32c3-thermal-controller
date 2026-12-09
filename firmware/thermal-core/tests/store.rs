//! 持久化记录编解码与 CRC-32。

use thermal_core::store::{crc32, decode_record, encode_record, RECORD_MAGIC, STORE_VERSION};

#[test]
fn crc32_matches_ieee_reference() {
    // 标准校验值："123456789" -> 0xCBF43926
    assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    assert_eq!(crc32(b""), 0x0000_0000);
}

#[test]
fn record_header_layout() {
    let payload = b"{}";
    let record = encode_record(payload);
    assert_eq!(&record[..4], &RECORD_MAGIC);
    assert_eq!(record[4], STORE_VERSION);
    assert_eq!(
        u16::from_le_bytes([record[5], record[6]]) as usize,
        payload.len()
    );
    assert_eq!(&record[7..9], payload);
    assert_eq!(record.len(), 7 + payload.len() + 4);
    let stored_crc = u32::from_le_bytes([
        record[record.len() - 4],
        record[record.len() - 3],
        record[record.len() - 2],
        record[record.len() - 1],
    ]);
    assert_eq!(stored_crc, crc32(payload));
}

#[test]
fn record_round_trip() {
    for payload in [
        Vec::new(),
        vec![0u8],
        b"{}".to_vec(),
        b"{\"schemaVersion\":1}".to_vec(),
        vec![0xABu8; 4096],
    ] {
        let record = encode_record(&payload);
        assert_eq!(decode_record(&record), Some(payload.as_slice()));
    }
}

#[test]
fn oversized_payload_is_rejected_without_panic() {
    let payload = vec![0u8; 65_536];
    assert!(encode_record(&payload).is_empty());
    assert_eq!(decode_record(&[]), None);
}

#[test]
fn decode_rejects_corruption() {
    let payload = "{\"deviceName\":\"温控器\"}".as_bytes();
    let record = encode_record(payload);

    // 载荷被改 → CRC 不符
    let mut corrupted = record.clone();
    corrupted[8] ^= 0x01;
    assert_eq!(decode_record(&corrupted), None);

    // CRC 被改
    let mut corrupted = record.clone();
    let last = corrupted.len() - 1;
    corrupted[last] ^= 0xFF;
    assert_eq!(decode_record(&corrupted), None);

    // 魔数不符
    let mut corrupted = record.clone();
    corrupted[0] = b'X';
    assert_eq!(decode_record(&corrupted), None);

    // 版本不符
    let mut corrupted = record.clone();
    corrupted[4] = STORE_VERSION + 1;
    assert_eq!(decode_record(&corrupted), None);

    // 长度字段不符
    let mut corrupted = record.clone();
    corrupted[5] = corrupted[5].wrapping_add(1);
    assert_eq!(decode_record(&corrupted), None);

    // 截断
    let mut truncated = record.clone();
    truncated.truncate(record.len() - 1);
    assert_eq!(decode_record(&truncated), None);
    assert_eq!(decode_record(&record[..7]), None);
    assert_eq!(decode_record(&record[..4]), None);
    assert_eq!(decode_record(&[]), None);

    // 尾部多余字节
    let mut extended = record.clone();
    extended.push(0x00);
    assert_eq!(decode_record(&extended), None);
}

#[test]
fn record_length_field_is_little_endian() {
    let payload = vec![0u8; 300];
    let record = encode_record(&payload);
    assert_eq!(record[5], 300u16 as u8);
    assert_eq!(record[6], (300u16 >> 8) as u8);
    assert_eq!(decode_record(&record), Some(payload.as_slice()));
}
