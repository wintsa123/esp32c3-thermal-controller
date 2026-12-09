//! 主机测试共用夹具：协议示例 JSON、ESP-IDF 镜像构造、真实镜像。
#![allow(dead_code)]

use sha2::{Digest, Sha256};

/// `protocol/README.md` 的配置对象示例（逐字复制）。
pub const CONFIG_EXAMPLE: &str = r#"{
  "schemaVersion": 1,
  "deviceName": "温控器",
  "overTempC": 90,
  "ntcSupplyMv": 3300,
  "outputs": [
    {"id":"fan_a","mode":"four_wire","frequencyHz":25000,"minStartPercent":25,"ppr":2},
    {"id":"fan_b","mode":"four_wire","frequencyHz":25000,"minStartPercent":25,"ppr":2},
    {"id":"pump","mode":"four_wire","frequencyHz":25000,"minStartPercent":30,"ppr":2}
  ],
  "groups": [
    {"id":"fan_group","outputs":["fan_a","fan_b"],"tachOutput":"fan_a","curve":[[25,0],[35,25],[60,100]]},
    {"id":"pump_group","outputs":["pump"],"tachOutput":"pump","curve":[[25,0],[35,30],[60,100]]}
  ]
}"#;

/// `protocol/README.md` 的状态对象示例（逐字复制）。
pub const STATUS_EXAMPLE: &str = r#"{
  "schemaVersion": 1,
  "firmwareVersion": "1.0.0",
  "deviceName": "温控器",
  "temperatureC": 42.5,
  "faults": [],
  "outputs": {
    "fan_a": {"dutyPercent":55,"rpm":1200},
    "fan_b": {"dutyPercent":55,"rpm":null},
    "pump": {"dutyPercent":35,"rpm":null}
  },
  "wifi": {"connected":true,"ipv4":"192.168.1.25"},
  "ota": {"state":"idle","progressPercent":0,"error":null,"uploadToken":null}
}"#;

/// 镜像 magic。
pub const IMAGE_MAGIC: u8 = 0xE9;
/// 校验字节初值。
pub const CHECKSUM_SEED: u8 = 0xEF;
/// 镜像头长度。
pub const IMAGE_HEADER_LEN: usize = 24;

/// 真实镜像夹具（espflash 产物，139,728 字节、5 段、entry 0x42010072）。
pub const REAL_IMAGE: &[u8] = include_bytes!("../data/esp_app_c3.bin");

/// 真实镜像的已知常量。
pub const REAL_IMAGE_LEN: usize = 139_728;
/// 真实镜像的规范长度。
pub const REAL_IMAGE_UNPADDED: usize = 139_680;
/// 真实镜像对齐后的摘要起始偏移。
pub const REAL_IMAGE_ALIGNED: usize = 139_696;

/// 按 ESP-IDF 规则计算校验字节：`0xEF ^ 所有段数据字节`（头与段头不参与）。
pub fn image_checksum(image: &[u8]) -> u8 {
    let mut checksum = CHECKSUM_SEED;
    let mut offset = IMAGE_HEADER_LEN;
    for _ in 0..image[1] {
        let data_len =
            u32::from_le_bytes([image[offset + 4], image[offset + 5], image[offset + 6], image[offset + 7]])
                as usize;
        for byte in &image[offset + 8..offset + 8 + data_len] {
            checksum ^= *byte;
        }
        offset += 8 + data_len;
    }
    checksum
}

/// 构造一个合法的 ESP-IDF app 镜像（含 XOR 校验字节与 SHA-256）。
///
/// 段数据按 4 字节补齐后再写入，`data_len` 为补齐后的长度（与真实镜像一致）。
pub fn build_image(segments: &[(u32, &[u8])], entry: u32) -> Vec<u8> {
    let mut image = vec![0u8; IMAGE_HEADER_LEN];
    image[0] = IMAGE_MAGIC;
    image[1] = segments.len() as u8;
    image[2] = 0x02;
    image[3] = 0x1F;
    image[4..8].copy_from_slice(&entry.to_le_bytes());
    for (address, data) in segments {
        let padded = (data.len() + 3) & !3;
        image.extend_from_slice(&address.to_le_bytes());
        image.extend_from_slice(&(padded as u32).to_le_bytes());
        image.extend_from_slice(data);
        while image.len() % 4 != 0 {
            image.push(0);
        }
    }
    let unpadded = image.len();
    let aligned = (unpadded + 1 + 15) & !15;
    let checksum = image_checksum(&image);
    // 对齐填充到校验字节之前，校验字节位于对齐块的最后一个字节。
    image.resize(aligned - 1, 0);
    image.push(checksum);
    debug_assert_eq!(image.len(), aligned);
    let mut hasher = Sha256::new();
    hasher.update(&image);
    let digest = hasher.finalize();
    image.extend_from_slice(digest.as_ref());
    image
}

/// 一个固定的合法样例镜像：1 段、5 字节数据（补齐到 8）。
/// unpadded = 40、aligned = 48、校验字节 @47、SHA-256 @48..80。
pub fn sample_image() -> Vec<u8> {
    build_image(&[(0x003F_4000, &[0xAA, 0xBB, 0xCC, 0xDD, 0xEE])], 0x4038_0000)
}

/// 样例镜像的校验字节偏移（aligned - 1）。
pub fn sample_checksum_offset() -> usize {
    47
}

/// 样例镜像中 SHA-256 的起始偏移。
pub fn sample_hash_offset() -> usize {
    48
}
