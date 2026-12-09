//! 无线模块入口（feature = "radio"）。
//!
//! 本文件由 lead 维护；`ble.rs`、`wifi.rs`、`http.rs` 由无线实现者维护。
//! 关闭 `radio` feature 时本模块不参与编译，主构建只包含本地温控与串口功能。
//!
//! 接线方式（见 `task-7` 与 `firmware/.probe-radio/README.md`）：
//!
//! ```text
//! 1. main.rs 在 esp_hal::init 之后、esp_rtos::start(timg0.timer0, FROM_CPU_INTR0) 之后调用这里；
//! 2. wifi::Sta::runner(WIFI, &mut NET_RESOURCES, seed) -> (Sta, embassy_net::Runner)；
//! 3. sta.stack() 取出 Stack（Copy），在进入 sta.run() 之前使用；
//! 4. 任务：net_runner.run() / ble::run(handlers, radio, resources) /
//!    http::OtaServer::new(token, update).serve(stack, http::HTTP_PORT) / sta.run(&mut creds)。
//! ```
//!
//! 凭据、配置持久化、令牌核销与 OTA 槽写入分别由 `src/store.rs`、`src/ota.rs`、`src/app.rs`
//! 通过 `wifi::CredentialSource`、`ble::BleHandlers`、`http::{TokenGate, OtaUpdate}` 实现。

pub mod ble;
pub mod http;
pub mod wifi;

/// 无线网络协议栈所需的套接字数量（HTTP OTA 上传使用）。
pub const NET_SOCKETS: usize = wifi::NET_SOCKETS;
