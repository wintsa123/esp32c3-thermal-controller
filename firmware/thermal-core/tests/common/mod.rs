//! 主机测试共用夹具：协议示例 JSON、合法 ESP-IDF 镜像构造。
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

/// 构造一个合法的 ESP-IDF app 镜像（含 XOR 校验字节与 SHA-256）。
///
/// `entry` 为入口地址，`segments` 为 (加载地址, 数据) 列表。
pub fn build_image(segments: &[(u32, &[u8])], entry: u32) -> Vec<u8> {
    let mut image = vec![0u8; 24];
    image[0] = IMAGE_MAGIC;
    image[1] = segments.len() as u8;
    image[2] = 0x02;
    image[3] = 0x1F;
    image[4..8].copy_from_slice(&entry.to_le_bytes());
    for (address, data) in segments {
        image.extend_from_slice(&address.to_le_bytes());
        image.extend_from_slice(&(data.len() as u32).to_le_bytes());
        image.extend_from_slice(data);
        while image.len() % 4 != 0 {
            image.push(0);
        }
    }
    let mut checksum = 0xEFu8;
    for byte in &image {
        checksum ^= *byte;
    }
    image.push(checksum);
    while image.len() % 16 != 0 {
        image.push(0);
    }
    let mut hasher = Sha256::new();
    hasher.update(&image);
    let digest = hasher.finalize();
    image.extend_from_slice(digest.as_ref());
    image
}

/// 一个固定的合法样例镜像：1 段 5 字节，正文 40 字节处为校验字节，
/// 48 字节处开始 SHA-256，总长 80 字节。
pub fn sample_image() -> Vec<u8> {
    build_image(&[(0x003F_4000, &[0xAA, 0xBB, 0xCC, 0xDD, 0xEE])], 0x4038_0000)
}

/// 样例镜像中 SHA-256 的起始偏移（用于篡改测试）。
pub fn sample_hash_offset() -> usize {
    48
}
