//! 温控器纯逻辑库（`no_std`，主机可测）。
//!
//! 模块与签名契约见 `firmware/INTERFACES.md` 第 2 节，对外行为以 `protocol/README.md`
//! 与 `Rev I 固件交接.md` 为准。本 crate 不依赖任何硬件 crate，所有外部输入
//! （JSON、BLE 分片、UART 行、OTA 镜像字节）的解析路径都不 panic、不 `unwrap()`。

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

mod num;

pub mod boot;
pub mod channel;
pub mod config;
pub mod control;
pub mod curve;
pub mod dhcp;
pub mod fan_test;
pub mod history;
pub mod ntc;
pub mod ota;
pub mod protocol;
pub mod records;
pub mod status;
pub mod store;

pub use boot::{BootAction, OtaImageState, SelfCheck};
pub use channel::{fan_en_duty_percent, ChannelPlan, ChannelRoute};
pub use config::{ConfigError, DeviceConfig, GroupConfig, OutputConfig, OutputId, OutputMode};
pub use control::{Faults, OutputCommand};
pub use curve::Node;
pub use ntc::NtcFault;
pub use status::{OtaState, OutputStatus, StatusReport};

/// 协议与镜像上限常量。
pub const SCHEMA_VERSION: u32 = 1;
pub const CONFIG_MAX_BYTES: usize = 4096;
pub const WIFI_MAX_BYTES: usize = 256;
pub const CONTROL_MAX_BYTES: usize = 256;
pub const STATUS_MAX_BYTES: usize = 1024;
pub const OTA_IMAGE_MAX_BYTES: u32 = 1_966_080;
pub const FIRMWARE_VERSION: &str = env!("CARGO_PKG_VERSION");
