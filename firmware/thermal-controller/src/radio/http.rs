//! Wi-Fi OTA 上传服务：明文 HTTP、无 TLS、无重定向；只监听 ESP 热点。
//!
//! 对外约定（`protocol/README.md`「Wi-Fi 配网与 OTA」「运行记录」）：
//! - `GET /api/v1/ota/proof?nonce=...`，不发送令牌，验证热点目标后再上传。
//! - `POST /api/v1/ota`，`Authorization: Bearer <token>`，令牌由
//!   `thermal_core::ota::UploadToken` 校验/核销（5 分钟有效、**只能成功使用一次**）。
//! - 镜像最大 [`OTA_IMAGE_MAX_BYTES`]；边收边写 inactive OTA 槽；校验通过后切槽。
//! - 状态码：200 成功切槽 / 400 空镜像·非镜像·校验失败 / 401 令牌问题 /
//!   404 路径不符 / 405 方法不符 / 409 已有 OTA 会话进行中 / 413 超长 /
//!   500 写入或切槽失败。
//! - 失败时不得留下可启动的半写入槽（一律 [`OtaUpdate::abort`]）。
//!
//! 只读排障与运行记录接口（GET，无鉴权，仅热点可达）：
//! - `GET /log`：最近运行日志；`GET /status`：脱敏状态 JSON。
//! - `GET /api/v1/records`：运行记录列表 JSON（新→旧，含正在写入的当前槽）。
//! - `GET /api/v1/records/<id>`：单条记录的二进制数据（32 字节头 + 采样点），
//!   只发送**已落盘**的采样；`<id>` 非数字或不存在 → 404；非 GET → 405；
//!   OTA 进行中 → 503 + `Retry-After`。
//!
//! ## 令牌核销时机（「只能成功使用一次」）
//!
//! 请求开始时只做**非破坏性校验**（[`TokenGate::check`]：已授权、未过期、未使用、
//! 与签发值一致），**不**核销；只有镜像写入 inactive 槽并由
//! [`OtaUpdate::finish`] 成功切槽之后才 [`TokenGate::consume`]。
//! 因此失败的上传不会烧掉令牌，手机端无需重新 `ota.authorize` 即可重试
//! （直到 5 分钟有效期结束）。
//!
//! 每个 Wi-Fi 接口串行处理连接，两个入口与 BLE 由共享 OTA 状态互斥。

use alloc::string::String;
use core::fmt::Write as _;

use embassy_net::{tcp::TcpSocket, Stack};
use embassy_time::{Duration, Timer};
use thermal_core::ota::{TokenError, UploadToken};
use thermal_core::records::{RecordInfo, RECORD_SAMPLE_BYTES, RECORD_SLOT_SAMPLES};
use thermal_core::status::OtaState;
use thermal_core::OTA_IMAGE_MAX_BYTES;

use super::diag;

/// OTA 上传路径（精确匹配，不接受查询串）。
pub const OTA_PATH: &str = "/api/v1/ota";
const PROOF_QUERY: &str = "/api/v1/ota/proof?nonce=";
/// 只读日志路径：`GET /log`（取出最近运行日志，便于不接串口时排障）。
pub const LOG_PATH: &str = "/log";
/// 只读状态路径：`GET /status`（与 BLE STATUS 特征同一份 JSON）。
pub const STATUS_PATH: &str = "/status";
/// 运行记录列表：`GET /api/v1/records`。
pub const RECORDS_PATH: &str = "/api/v1/records";
/// 单条运行记录数据：`GET /api/v1/records/<id>`。
pub const RECORDS_PREFIX: &str = "/api/v1/records/";
/// 日志响应体上限（字节）。
const LOG_BODY_MAX: usize = 6144;
/// 监听端口（明文 HTTP）。
pub const HTTP_PORT: u16 = 80;
/// 单条记录数据的分块大小（5 字节采样点 × 100 = 500 字节）。
const RECORD_STREAM_CHUNK: usize = 500;
/// OTA 进行中拒绝运行记录数据接口时的重试提示（秒）。
const RECORD_RETRY_AFTER_SECS: u32 = 30;

/// 成功：镜像写入并校验通过、启动分区已切换。
pub const HTTP_OK: u16 = 200;
/// 镜像为空 / 非 ESP-IDF app 镜像 / 镜像校验失败。
pub const HTTP_BAD_REQUEST: u16 = 400;
/// 令牌缺失、过期、已使用或与签发值不符。
pub const HTTP_UNAUTHORIZED: u16 = 401;
/// 非 `POST /api/v1/ota`。
pub const HTTP_NOT_FOUND: u16 = 404;
/// 方法不是 POST。
pub const HTTP_METHOD_NOT_ALLOWED: u16 = 405;
/// 超过 [`OTA_IMAGE_MAX_BYTES`]。
pub const HTTP_PAYLOAD_TOO_LARGE: u16 = 413;
/// 已有 OTA 上传会话进行中。
pub const HTTP_CONFLICT: u16 = 409;
/// 写入或切槽失败（启动分区未改变）。
pub const HTTP_INTERNAL_ERROR: u16 = 500;
/// 服务暂不可用（OTA 进行中时运行记录数据接口让路）。
pub const HTTP_SERVICE_UNAVAILABLE: u16 = 503;

/// 请求头 / 单次读取缓冲区上限。
const BUFFER_MAX: usize = 1024;
/// 单次 TCP 读写超时（注意：是"空闲"超时，不是请求总期限）。
const SOCKET_TIMEOUT: Duration = Duration::from_secs(30);
/// **单个请求的整体期限**（秒）：覆盖慢速发头与慢速上传，防止对端无限期占住唯一连接槽。
const REQUEST_TIMEOUT_SECS: u64 = 300;
/// 进度上报间隔（字节）。
const PROGRESS_STEP: u32 = 65_536;

/// ESP-IDF app 镜像 magic（`thermal_core::ota::validate_image` 的第一条判据）。
const IMAGE_MAGIC: u8 = 0xE9;

/// 令牌校验与核销：由 app 层实现（内部通常借用 `thermal_core::ota::UploadToken`）。
///
/// 拆成两个方法是为了让**失败的上传不消耗令牌**（协议：令牌「只能成功使用一次」）：
/// [`TokenGate::check`] 在请求开始时做非破坏性校验，
/// [`TokenGate::consume`] 只在镜像写入 inactive 槽并成功切槽之后调用。
pub trait TokenGate {
    /// 非破坏性挑战应答；返回值不能直接用于上传授权。
    fn hotspot_proof(&self, nonce: &str, now_secs: u64) -> Option<[u8; 32]>;

    /// 非破坏性校验：已授权、未过期、未使用、且与签发值一致。**不得**置 `used`。
    fn check(&mut self, presented: &str, now_secs: u64) -> Result<(), TokenError>;

    /// 核销令牌（置 `used`）。仅在镜像写入 inactive 槽并成功切槽之后调用。
    fn consume(&mut self, presented: &str, now_secs: u64) -> Result<(), TokenError>;
}

/// 非破坏性校验的参考实现（`RadioBridge` 可直接调用）。
///
/// 直接转调 `thermal_core::ota::UploadToken::verify`（只读，不置 `used`），
/// 保持「校验」与「核销」分离：失败的上传不消耗令牌。
pub fn check_token(token: &UploadToken, presented: &str, now_secs: u64) -> Result<(), TokenError> {
    token.verify(presented, now_secs)
}

/// 收尾失败的原因，用于区分 400 与 500。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtaError {
    /// BLE 或另一个 Wi-Fi 接口正在更新（→ 409）。
    Busy,
    /// 内容不是合法的 ESP-IDF app 镜像（→ 400）。
    NotImage,
    /// 写入或切槽失败（→ 500，启动分区未改变）。
    Write,
}

/// inactive 槽写入与切槽：由 `crate::ota` 实现（esp-bootloader-esp-idf 的 OTA 分区）。
pub trait OtaUpdate {
    /// 开始写入 inactive 槽；`image_len` 为 HTTP `Content-Length`。
    fn begin(&mut self, image_len: u32) -> Result<(), OtaError>;
    /// 边收边写。
    fn write(&mut self, data: &[u8]) -> Result<(), OtaError>;
    /// 完成镜像校验并切换启动分区；成功返回时启动分区已改变。
    fn finish(&mut self) -> Result<(), OtaError>;
    /// 中止：必须保证不留下可启动的半写入槽。
    fn abort(&mut self);
    /// 更新 OTA 状态（供状态 JSON 的 `ota` 字段使用）。
    fn set_state(&mut self, state: OtaState, progress_percent: u8, error: Option<&str>);
    /// 传输端发出成功应答之后，安排设备重启。
    fn schedule_reboot(&mut self);

    /// 组装只读状态 JSON（供 `GET /status`）；返回 `None` 表示组装失败。
    fn status_json(&mut self) -> Option<String>;
}

/// 运行记录（时间序列）的只读数据源：由 app 层实现。
///
/// **全部同步**：读 flash 的实现只能把字节拷进调用方缓冲后立即返回，
/// 不得在内部 `await`（HTTP 层负责随后把字节写到 socket）。
pub trait RecordSource {
    /// OTA 是否正在进行（进行中时数据接口返回 503 + `Retry-After`）。
    fn ota_busy(&self) -> bool;

    /// 组装 `GET /api/v1/records` 的 JSON（新→旧；含正在写入、尚未落盘的当前槽）。
    fn records_json(&mut self) -> Option<String>;

    /// 按 id 查记录头部（`count`/`crc32` 只覆盖已落盘采样）。
    fn record_header(&mut self, id: u32) -> Option<RecordInfo>;

    /// 从记录头部之后读一段已落盘采样字节，返回写入 `buf` 的字节数。
    fn read_samples(&mut self, id: u32, start_sample: u32, buf: &mut [u8]) -> Option<usize>;
}

/// 请求分类。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Request {
    /// `POST /api/v1/ota`。
    Ota {
        token: Option<String>,
    },
    Proof {
        nonce: heapless::String<32>,
    },
    /// `GET /log`：只读运行日志。
    Log,
    /// `GET /status`：只读状态 JSON。
    Status,
    /// `GET /api/v1/records`：运行记录列表 JSON。
    Records,
    /// `GET /api/v1/records/<id>`：单条记录的二进制数据。
    Record {
        id: u32,
    },
    /// 方法不是 POST（且不是允许的 GET）。
    WrongMethod,
    /// 路径不符。
    WrongPath,
    /// 请求头非法。
    Malformed,
}

/// 明文 HTTP OTA 服务（同时提供只读日志/状态与运行记录接口）。
pub struct OtaServer<'a> {
    token: &'a mut dyn TokenGate,
    update: &'a mut dyn OtaUpdate,
    records: &'a mut dyn RecordSource,
}

impl<'a> OtaServer<'a> {
    /// `token` / `update` / `records` 由 app 层提供（各自通常是内部持锁的共享状态）。
    pub fn new(
        token: &'a mut dyn TokenGate,
        update: &'a mut dyn OtaUpdate,
        records: &'a mut dyn RecordSource,
    ) -> Self {
        Self {
            token,
            update,
            records,
        }
    }

    /// 常驻服务循环，每个实例只监听对应的 Wi-Fi 协议栈。
    pub async fn serve(&mut self, stack: Stack<'_>, port: u16) -> ! {
        let mut rx = [0u8; BUFFER_MAX];
        let mut tx = [0u8; BUFFER_MAX];
        loop {
            let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
            socket.set_timeout(Some(SOCKET_TIMEOUT));
            if socket.accept(port).await.is_err() {
                Timer::after(Duration::from_millis(50)).await;
                continue;
            }
            // 收到连接即算"有人在用热点"：刷新空闲计时，避免热点在使用中被自动关闭。
            super::wifi::note_activity();
            // 单请求单连接；不做重定向、不做 TLS。
            //
            // **必须有整体期限**：`socket.set_timeout` 在 smoltcp 里是"收到最后一个包之后的
            // 空闲超时"，对端每 <30 秒发 1 个字节就能无限期占住这个唯一的连接槽，
            // 进而让 OTA 无法开始、Wi-Fi 重配置与延迟复位被无限期推迟。
            let mut is_upload = false;
            match embassy_time::with_timeout(
                Duration::from_secs(REQUEST_TIMEOUT_SECS),
                self.handle(&mut socket, &mut is_upload),
            )
            .await
            {
                Ok(result) => {
                    let _ = result;
                }
                Err(_) => {
                    if is_upload {
                        diag::push(format_args!("ota: Wi-Fi 上传超过请求总时限"));
                    }
                    // 超时：中止可能进行中的 OTA 会话，避免留下忙态。
                    self.update.abort();
                    self.update
                        .set_state(OtaState::Failed, 0, Some("ota_timeout"));
                }
            }
            socket.close();
            Timer::after(Duration::from_millis(10)).await;
        }
    }

    /// 处理一个连接。
    async fn handle(&mut self, socket: &mut TcpSocket<'_>, is_upload: &mut bool) -> Result<(), ()> {
        let mut buf = [0u8; BUFFER_MAX];
        let (head_end, buffered_body) = match read_head(socket, &mut buf).await {
            Ok(found) => found,
            Err(()) => return Err(()),
        };

        let head = match core::str::from_utf8(&buf[..head_end]) {
            Ok(head) => head,
            Err(_) => {
                return respond(socket, HTTP_BAD_REQUEST).await;
            }
        };

        let (request, content_length) = parse_head(head);
        let (token, length) = match request {
            Request::Proof { nonce } => {
                if buffered_body != 0 || content_length.is_some_and(|len| len != 0) {
                    diag::push(format_args!("ota: Wi-Fi 热点校验请求含正文（HTTP 400）"));
                    return respond(socket, HTTP_BAD_REQUEST).await;
                }
                let now = embassy_time::Instant::now().as_secs();
                let Some(proof) = self.token.hotspot_proof(&nonce, now) else {
                    diag::push(format_args!("ota: Wi-Fi 热点校验未获授权（HTTP 401）"));
                    return respond(socket, HTTP_UNAUTHORIZED).await;
                };
                let mut header = heapless::String::<160>::new();
                header
                    .push_str(concat!(
                        "HTTP/1.1 200 OK\r\nConnection: close\r\n",
                        "Content-Length: 0\r\nX-Thermo-Proof: "
                    ))
                    .map_err(|_| ())?;
                for byte in proof {
                    write!(header, "{byte:02x}").map_err(|_| ())?;
                }
                header.push_str("\r\n\r\n").map_err(|_| ())?;
                let result = send_response(socket, header.as_bytes()).await;
                if result.is_ok() {
                    diag::push(format_args!("ota: Wi-Fi 已发送热点校验应答"));
                } else {
                    diag::push(format_args!("ota: Wi-Fi 热点校验应答发送失败"));
                }
                return result;
            }
            Request::WrongMethod => return respond(socket, HTTP_METHOD_NOT_ALLOWED).await,
            Request::WrongPath => return respond(socket, HTTP_NOT_FOUND).await,
            Request::Malformed => return respond(socket, HTTP_BAD_REQUEST).await,
            Request::Log => {
                if buffered_body != 0 || content_length.is_some_and(|len| len != 0) {
                    return respond(socket, HTTP_BAD_REQUEST).await;
                }
                // 只读：不触碰 OTA 状态，也不消耗令牌。
                let mut body = String::new();
                diag::snapshot_into(&mut body, LOG_BODY_MAX);
                return send_body(
                    socket,
                    HTTP_OK,
                    "OK",
                    "text/plain; charset=utf-8",
                    body.as_bytes(),
                )
                .await;
            }
            Request::Status => {
                if buffered_body != 0 || content_length.is_some_and(|len| len != 0) {
                    return respond(socket, HTTP_BAD_REQUEST).await;
                }
                let Some(json) = self.update.status_json() else {
                    return respond(socket, HTTP_INTERNAL_ERROR).await;
                };
                return send_body(socket, HTTP_OK, "OK", "application/json", json.as_bytes()).await;
            }
            Request::Records => {
                if buffered_body != 0 || content_length.is_some_and(|len| len != 0) {
                    return respond(socket, HTTP_BAD_REQUEST).await;
                }
                // 只读：不触碰 OTA 状态、也不消耗令牌。列表只来自 RAM 元数据。
                let Some(json) = self.records.records_json() else {
                    return respond(socket, HTTP_INTERNAL_ERROR).await;
                };
                return send_body(
                    socket,
                    HTTP_OK,
                    "OK",
                    "application/json; charset=utf-8",
                    json.as_bytes(),
                )
                .await;
            }
            Request::Record { id } => {
                if buffered_body != 0 || content_length.is_some_and(|len| len != 0) {
                    return respond(socket, HTTP_BAD_REQUEST).await;
                }
                // OTA 进行中让路：数据接口可能连续读 flash，避免拖慢 OTA 收尾。
                if self.records.ota_busy() {
                    return respond_retry_after(socket).await;
                }
                let Some(header) = self.records.record_header(id) else {
                    return respond(socket, HTTP_NOT_FOUND).await;
                };
                return self.send_record(socket, id, &header).await;
            }
            Request::Ota { token } => {
                *is_upload = true;
                diag::push(format_args!("ota: Wi-Fi 收到上传请求"));
                // 令牌缺失 → 401（不区分「缺失」与「无效」，避免信息泄漏）。
                let Some(token) = token else {
                    diag::push(format_args!("ota: Wi-Fi 上传认证失败（HTTP 401）"));
                    return respond(socket, HTTP_UNAUTHORIZED).await;
                };
                let Some(length) = content_length.filter(|length| *length != 0) else {
                    diag::push(format_args!("ota: Wi-Fi 上传长度无效（HTTP 400）"));
                    return respond(socket, HTTP_BAD_REQUEST).await;
                };
                if length > OTA_IMAGE_MAX_BYTES {
                    diag::push(format_args!("ota: Wi-Fi 镜像长度超限（HTTP 413）"));
                    return respond(socket, HTTP_PAYLOAD_TOO_LARGE).await;
                }
                // 只校验，不核销：失败的上传不能烧掉令牌。
                let now = embassy_time::Instant::now().as_secs();
                if self.token.check(&token, now).is_err() {
                    diag::push(format_args!("ota: Wi-Fi 上传认证失败（HTTP 401）"));
                    return respond(socket, HTTP_UNAUTHORIZED).await;
                }
                (token, length)
            }
        };

        // 令牌已校验通过；从这里开始任何失败都必须 abort，避免留下半写入槽。
        let code = self
            .transfer(socket, &token, length, &mut buf, head_end, buffered_body)
            .await;
        // 即使对端断开，已经成功切槽也应重启；不要无限等待 HTTP 应答发送完毕。
        let result =
            embassy_time::with_timeout(Duration::from_secs(3), respond(socket, code)).await;
        if code == HTTP_OK {
            if !matches!(result, Ok(Ok(()))) {
                diag::push(format_args!("ota: Wi-Fi 镜像已切槽，成功应答发送失败"));
            }
            self.update.schedule_reboot();
        }
        result.map_err(|_| ())?
    }

    /// 发送单条运行记录：32 字节二进制头 + 已落盘的 `sampleCount × 5` 字节采样点。
    ///
    /// 分块读取/发送：栈上只有 [`RECORD_STREAM_CHUNK`] 字节的块缓冲（不会一次开 8 KiB）；
    /// 每块「读 flash → 释放借用 → 写 socket」严格分开，flash 借用不跨越 `await`。
    async fn send_record(
        &mut self,
        socket: &mut TcpSocket<'_>,
        id: u32,
        record: &RecordInfo,
    ) -> Result<(), ()> {
        let count = record.count.min(RECORD_SLOT_SAMPLES);
        let sample_bytes = count as usize * RECORD_SAMPLE_BYTES;
        let length = sample_bytes as u32 + thermal_core::records::RECORD_SLOT_HEADER_BYTES as u32;
        let mut head: heapless::String<192> = heapless::String::new();
        write!(
            head,
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/octet-stream\r\nContent-Length: {length}\r\n\r\n"
        )
        .map_err(|_| ())?;
        send_response(socket, head.as_bytes()).await?;
        let wire = thermal_core::records::encode_wire_header(record);
        send_response(socket, &wire).await?;

        let mut chunk = [0u8; RECORD_STREAM_CHUNK];
        let mut sent = 0u32;
        while sent < count {
            let per_chunk = (RECORD_STREAM_CHUNK / RECORD_SAMPLE_BYTES) as u32;
            let take = (count - sent).min(per_chunk);
            let want = take as usize * RECORD_SAMPLE_BYTES;
            let Some(read) = self.records.read_samples(id, sent, &mut chunk[..want]) else {
                // 头已发出，无法再改状态码：只能断开连接让客户端判为失败。
                return Err(());
            };
            if read == 0 {
                return Err(());
            }
            send_response(socket, &chunk[..read]).await?;
            sent += (read / RECORD_SAMPLE_BYTES) as u32;
        }
        Ok(())
    }

    /// 收完正文、写 inactive 槽、校验并切槽，返回要回给手机的状态码。
    ///
    /// 正文开头已缓冲在 `buf[head_end .. head_end + buffered_body]`。
    async fn transfer(
        &mut self,
        socket: &mut TcpSocket<'_>,
        token: &str,
        length: u32,
        buf: &mut [u8],
        head_end: usize,
        buffered_body: usize,
    ) -> u16 {
        match self.update.begin(length) {
            Ok(()) => diag::push(format_args!("ota: Wi-Fi 开始接收镜像（{length} 字节）")),
            Err(OtaError::Busy) => {
                diag::push(format_args!("ota: Wi-Fi 已有更新会话（HTTP 409）"));
                return HTTP_CONFLICT;
            }
            Err(_) => {
                diag::push(format_args!("ota: Wi-Fi 无法准备写入分区（HTTP 500）"));
                self.update.set_state(OtaState::Failed, 0, Some("ota_slot"));
                return HTTP_INTERNAL_ERROR;
            }
        }

        let mut received: u32 = 0;
        let mut reported: u32 = 0;

        if buffered_body > 0 {
            let initial = &buf[head_end..head_end + buffered_body];
            if initial[0] != IMAGE_MAGIC {
                // 非 ESP-IDF app 镜像。
                diag::push(format_args!("ota: Wi-Fi 镜像头无效（HTTP 400）"));
                self.fail();
                return HTTP_BAD_REQUEST;
            }
            if (buffered_body as u32) > length {
                diag::push(format_args!("ota: Wi-Fi 正文超出声明长度（HTTP 400）"));
                self.fail();
                return HTTP_BAD_REQUEST;
            }
            if let Err(code) = self.push(initial, length, &mut received, &mut reported) {
                self.fail();
                return code;
            }
        }

        while received < length {
            let want = ((length - received) as usize).min(buf.len());
            let read = match socket.read(&mut buf[..want]).await {
                Ok(0) => {
                    // 对端提前关闭：镜像不完整。
                    diag::push(format_args!(
                        "ota: Wi-Fi 客户端提前断开，已收 {received}/{length} 字节"
                    ));
                    self.fail();
                    return HTTP_BAD_REQUEST;
                }
                Ok(read) => read,
                Err(_) => {
                    diag::push(format_args!(
                        "ota: Wi-Fi 读取上传正文失败，已收 {received}/{length} 字节"
                    ));
                    self.fail();
                    return HTTP_INTERNAL_ERROR;
                }
            };
            if let Err(code) = self.push(&buf[..read], length, &mut received, &mut reported) {
                self.fail();
                return code;
            }
        }

        // 完整镜像：校验 + 切槽。
        self.update.set_state(OtaState::Verifying, 100, None);
        match self.update.finish() {
            Ok(()) => {
                // 「只能成功使用一次」：切槽成功后才核销。此处的核销失败只可能是上传
                // 跨过了 5 分钟有效期（值已在请求开始时校验过），令牌本身已不可用，
                // 不影响本次已成功的结果。
                let _ = self
                    .token
                    .consume(token, embassy_time::Instant::now().as_secs());
                self.update.set_state(OtaState::Applying, 100, None);
                diag::push(format_args!("ota: Wi-Fi 镜像已校验并切槽（{length} 字节）"));
                HTTP_OK
            }
            Err(OtaError::NotImage) => {
                diag::push(format_args!("ota: Wi-Fi 完整镜像校验失败（HTTP 400）"));
                self.fail();
                HTTP_BAD_REQUEST
            }
            Err(_) => {
                diag::push(format_args!("ota: Wi-Fi 完成写入或切槽失败（HTTP 500）"));
                self.update.abort();
                self.update
                    .set_state(OtaState::Failed, 100, Some("ota_write"));
                HTTP_INTERNAL_ERROR
            }
        }
    }

    /// 把一段正文写进 inactive 槽，并按 [`PROGRESS_STEP`] 上报进度。
    fn push(
        &mut self,
        data: &[u8],
        length: u32,
        received: &mut u32,
        reported: &mut u32,
    ) -> Result<(), u16> {
        let mut cursor = 0usize;
        while cursor < data.len() {
            let take = (data.len() - cursor).min(PROGRESS_STEP as usize);
            self.update
                .write(&data[cursor..cursor + take])
                .map_err(|error| {
                    let (code, reason) = match error {
                        OtaError::NotImage => (HTTP_BAD_REQUEST, "接收时镜像校验失败"),
                        _ => (HTTP_INTERNAL_ERROR, "写入分区失败"),
                    };
                    diag::push(format_args!("ota: Wi-Fi {reason}（HTTP {code}）"));
                    code
                })?;
            *received += take as u32;
            cursor += take;
            if *received - *reported >= PROGRESS_STEP {
                *reported = *received;
                let percent = ((*received as u64 * 100) / length as u64) as u8;
                self.update.set_state(OtaState::Receiving, percent, None);
            }
        }
        Ok(())
    }

    /// 失败清理：保证没有可启动的半写入槽。
    fn fail(&mut self) {
        self.update.abort();
        self.update
            .set_state(OtaState::Failed, 0, Some("ota_rejected"));
    }
}

/// 发送状态码响应；响应体为空。
async fn respond(socket: &mut TcpSocket<'_>, code: u16) -> Result<(), ()> {
    let reason = match code {
        HTTP_OK => "OK",
        HTTP_BAD_REQUEST => "Bad Request",
        HTTP_UNAUTHORIZED => "Unauthorized",
        HTTP_NOT_FOUND => "Not Found",
        HTTP_METHOD_NOT_ALLOWED => "Method Not Allowed",
        HTTP_PAYLOAD_TOO_LARGE => "Payload Too Large",
        HTTP_CONFLICT => "Conflict",
        HTTP_INTERNAL_ERROR => "Internal Server Error",
        HTTP_SERVICE_UNAVAILABLE => "Service Unavailable",
        _ => "Error",
    };
    let mut head: heapless::String<96> = heapless::String::new();
    let _ = write!(
        head,
        "HTTP/1.1 {code} {reason}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    );
    send_response(socket, head.as_bytes()).await
}

/// 503 + `Retry-After`：OTA 进行中时运行记录数据接口暂时不可用。
async fn respond_retry_after(socket: &mut TcpSocket<'_>) -> Result<(), ()> {
    let mut head: heapless::String<128> = heapless::String::new();
    let _ = write!(
        head,
        "HTTP/1.1 {} Service Unavailable\r\nConnection: close\r\nRetry-After: {}\r\nContent-Length: 0\r\n\r\n",
        HTTP_SERVICE_UNAVAILABLE, RECORD_RETRY_AFTER_SECS
    );
    send_response(socket, head.as_bytes()).await
}

/// 发送带响应体的只读响应（`Connection: close`，写完即关）。
async fn send_body(
    socket: &mut TcpSocket<'_>,
    code: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
) -> Result<(), ()> {
    let mut head: heapless::String<160> = heapless::String::new();
    write!(
        head,
        "HTTP/1.1 {code} {reason}\r\nConnection: close\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .map_err(|_| ())?;
    send_response(socket, head.as_bytes()).await?;
    if body.is_empty() {
        return Ok(());
    }
    send_response(socket, body).await
}

async fn send_response(socket: &mut TcpSocket<'_>, mut pending: &[u8]) -> Result<(), ()> {
    while !pending.is_empty() {
        let written = socket.write(pending).await.map_err(|_| ())?;
        if written == 0 {
            return Err(());
        }
        pending = &pending[written..];
    }
    socket.flush().await.map_err(|_| ())
}

/// 读到请求头结束：返回 `(头部末尾下标, 正文已缓冲字节数)`。
async fn read_head(socket: &mut TcpSocket<'_>, buf: &mut [u8]) -> Result<(usize, usize), ()> {
    let mut filled = 0usize;
    loop {
        if let Some(end) = find_head_end(&buf[..filled]) {
            return Ok((end, filled - end));
        }
        if filled == buf.len() {
            // 请求头超长。
            return Err(());
        }
        let read = socket.read(&mut buf[filled..]).await.map_err(|_| ())?;
        if read == 0 {
            return Err(());
        }
        filled += read;
    }
}

/// 返回 `\r\n\r\n` 之后的下标。
fn find_head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

/// 解析请求头，返回请求分类与 `Content-Length`。
fn parse_head(head: &str) -> (Request, Option<u32>) {
    let mut lines = head.split("\r\n");
    let Some(request_line) = lines.next() else {
        return (Request::Malformed, None);
    };
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(_version)) = (parts.next(), parts.next(), parts.next())
    else {
        return (Request::Malformed, None);
    };

    let mut token: Option<String> = None;
    let mut content_length: Option<u32> = None;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return (Request::Malformed, None);
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("authorization") {
            token = bearer(value).map(String::from);
        } else if name.eq_ignore_ascii_case("content-length") {
            content_length = value.parse::<u32>().ok();
        }
    }

    if method == "GET" {
        if let Some(nonce) = target.strip_prefix(PROOF_QUERY) {
            if nonce.len() == 32
                && nonce
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                if let Ok(nonce) = heapless::String::try_from(nonce) {
                    return (Request::Proof { nonce }, content_length);
                }
            }
            return (Request::Malformed, content_length);
        }
        // 只读排障接口：不参与 OTA，也不消耗令牌。
        if target == LOG_PATH {
            return (Request::Log, content_length);
        }
        if target == STATUS_PATH {
            return (Request::Status, content_length);
        }
        // 运行记录：列表与单条数据都只读。`<id>` 必须是纯十进制数字，否则 404。
        if target == RECORDS_PATH {
            return (Request::Records, content_length);
        }
        if let Some(rest) = target.strip_prefix(RECORDS_PREFIX) {
            return match rest.parse::<u32>() {
                Ok(id) => (Request::Record { id }, content_length),
                Err(_) => (Request::WrongPath, content_length),
            };
        }
        return (Request::WrongPath, content_length);
    }
    if method != "POST" {
        return (Request::WrongMethod, content_length);
    }
    // 运行记录接口只支持 GET：其他方法（含 POST）一律 405，而不是 404。
    if target == RECORDS_PATH || target.starts_with(RECORDS_PREFIX) {
        return (Request::WrongMethod, content_length);
    }
    if target != OTA_PATH {
        return (Request::WrongPath, content_length);
    }
    (Request::Ota { token }, content_length)
}

/// 提取 `Bearer <token>`；方案名大小写不敏感，令牌本身保持原样。
fn bearer(value: &str) -> Option<&str> {
    let (scheme, rest) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = rest.trim();
    if token.is_empty() {
        return None;
    }
    Some(token)
}
