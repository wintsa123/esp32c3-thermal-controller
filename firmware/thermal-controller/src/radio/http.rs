//! 局域网 OTA 上传服务：明文 HTTP、无 TLS、无重定向，只监听 Wi-Fi STA 地址。
//!
//! 对外约定（`protocol/README.md`「配网及 OTA」）：
//! - `POST /api/v1/ota`，`Authorization: Bearer <token>`，令牌由
//!   `thermal_core::ota::UploadToken` 核销（5 分钟有效、只能成功使用一次）。
//! - 镜像最大 [`OTA_IMAGE_MAX_BYTES`]；边收边写 inactive OTA 槽；校验通过后切槽。
//! - 状态码：200 成功切槽 / 400 空镜像·非镜像·校验失败 / 401 令牌问题 /
//!   404 路径不符 / 405 方法不符 / 413 超长 / 500 写入或切槽失败。
//! - 失败时不得留下可启动的半写入槽（一律 [`OtaUpdate::abort`]）。
//!
//! 只使用 STA 协议栈（[`super::wifi::Sta::stack`]）即可保证「仅接受 Wi-Fi STA 地址」：
//! 该栈只绑定 STA 接口，不存在 AP/其他接口的监听地址。

use alloc::string::String;
use core::fmt::Write as _;

use embassy_net::{Stack, tcp::TcpSocket};
use embassy_time::{Duration, Timer};
use thermal_core::OTA_IMAGE_MAX_BYTES;
use thermal_core::ota::TokenError;
use thermal_core::status::OtaState;

/// OTA 上传路径（精确匹配，不接受查询串）。
pub const OTA_PATH: &str = "/api/v1/ota";
/// 监听端口（明文 HTTP）。
pub const HTTP_PORT: u16 = 80;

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
/// 写入或切槽失败（启动分区未改变）。
pub const HTTP_INTERNAL_ERROR: u16 = 500;

/// 请求头上限（含 CRLFCRLF）。
const HEADER_MAX: usize = 1024;
/// 单次读取缓冲区上限。
const READ_CHUNK: usize = 1024;
/// 单次 TCP 读写超时。
const SOCKET_TIMEOUT: Duration = Duration::from_secs(30);
/// 进度上报间隔（字节）。
const PROGRESS_STEP: u32 = 65_536;

/// ESP-IDF app 镜像 magic（`thermal_core::ota::validate_image` 的第一条判据）。
const IMAGE_MAGIC: u8 = 0xE9;

/// 令牌核销：由 app 层实现，内部调用 `UploadToken::consume`。
pub trait TokenGate {
    /// 核销一次性令牌；`now_secs` 为当前时刻（秒）。
    fn consume(&mut self, presented: &str, now_secs: u64) -> Result<(), TokenError>;
}

impl<F> TokenGate for F
where
    F: FnMut(&str, u64) -> Result<(), TokenError>,
{
    fn consume(&mut self, presented: &str, now_secs: u64) -> Result<(), TokenError> {
        self(presented, now_secs)
    }
}

/// 收尾失败的原因，用于区分 400 与 500。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtaError {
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
}

/// 请求分类。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Request {
    /// `POST /api/v1/ota`。
    Ota { token: Option<String> },
    /// 方法不是 POST。
    WrongMethod,
    /// 路径不符。
    WrongPath,
    /// 请求头非法。
    Malformed,
}

/// 明文 HTTP OTA 服务。
pub struct OtaServer<'a> {
    token: &'a mut dyn TokenGate,
    update: &'a mut dyn OtaUpdate,
}

impl<'a> OtaServer<'a> {
    /// `token` 与 `update` 由 app 层提供（各自通常是内部持锁的共享状态）。
    pub fn new(token: &'a mut dyn TokenGate, update: &'a mut dyn OtaUpdate) -> Self {
        Self { token, update }
    }

    /// 常驻服务循环。`stack` 必须是 Wi-Fi STA 协议栈。
    pub async fn serve(&mut self, stack: Stack<'_>, port: u16) -> ! {
        let mut rx = [0u8; READ_CHUNK];
        let mut tx = [0u8; READ_CHUNK];
        loop {
            let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
            socket.set_timeout(Some(SOCKET_TIMEOUT));
            if socket.accept(port).await.is_err() {
                Timer::after(Duration::from_millis(50)).await;
                continue;
            }
            // 单请求单连接；不做重定向、不做 TLS。
            let _ = self.handle(&mut socket).await;
            socket.close();
            Timer::after(Duration::from_millis(10)).await;
        }
    }

    /// 处理一个连接。
    async fn handle(&mut self, socket: &mut TcpSocket<'_>) -> Result<(), ()> {
        let mut buf = [0u8; HEADER_MAX];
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
        let length = match request {
            Request::WrongMethod => return respond(socket, HTTP_METHOD_NOT_ALLOWED).await,
            Request::WrongPath => return respond(socket, HTTP_NOT_FOUND).await,
            Request::Malformed => return respond(socket, HTTP_BAD_REQUEST).await,
            Request::Ota { token } => {
                // 令牌缺失 → 401（不区分「缺失」与「无效」，避免信息泄漏）。
                let Some(token) = token else {
                    return respond(socket, HTTP_UNAUTHORIZED).await;
                };
                let Some(length) = content_length else {
                    return respond(socket, HTTP_BAD_REQUEST).await;
                };
                if length > OTA_IMAGE_MAX_BYTES {
                    return respond(socket, HTTP_PAYLOAD_TOO_LARGE).await;
                }
                if length == 0 {
                    return respond(socket, HTTP_BAD_REQUEST).await;
                }
                let now = embassy_time::Instant::now().as_secs();
                if self.token.consume(&token, now).is_err() {
                    return respond(socket, HTTP_UNAUTHORIZED).await;
                }
                length
            }
        };

        // 令牌已核销；从这里开始任何失败都必须 abort，避免留下半写入槽。
        if self.update.begin(length).is_err() {
            self.update.abort();
            self.update.set_state(OtaState::Failed, 0, Some("ota_slot"));
            return respond(socket, HTTP_INTERNAL_ERROR).await;
        }
        self.update.set_state(OtaState::Receiving, 0, None);

        // 正文：先处理已经读进缓冲区的部分，再继续拉取。
        let mut received: u32 = 0;
        let mut reported: u32 = 0;
        let initial = &buf[head_end..head_end + buffered_body];
        if let Err(code) = self.consume_body(initial, &mut received, &mut reported, length) {
            self.fail();
            return respond(socket, code).await;
        }

        while received < length {
            let want = ((length - received) as usize).min(HEADER_MAX);
            let read = match socket.read(&mut buf[..want]).await {
                Ok(0) => {
                    // 对端提前关闭：镜像不完整。
                    self.fail();
                    return respond(socket, HTTP_BAD_REQUEST).await;
                }
                Ok(read) => read,
                Err(_) => {
                    self.fail();
                    return respond(socket, HTTP_INTERNAL_ERROR).await;
                }
            };
            let slice_start = 0;
            let slice_end = read;
            let mut cursor = slice_start;
            while cursor < slice_end {
                let take = (slice_end - cursor).min(PROGRESS_STEP as usize);
                if self.update.write(&buf[cursor..cursor + take]).is_err() {
                    self.fail();
                    return respond(socket, HTTP_INTERNAL_ERROR).await;
                }
                received += take as u32;
                cursor += take;
                if received - reported >= PROGRESS_STEP {
                    reported = received;
                    let percent = ((received as u64 * 100) / length as u64) as u8;
                    self.update.set_state(OtaState::Receiving, percent, None);
                }
            }
        }

        // 完整镜像：校验 + 切槽。
        self.update.set_state(OtaState::Verifying, 100, None);
        match self.update.finish() {
            Ok(()) => {
                self.update.set_state(OtaState::Applying, 100, None);
                respond(socket, HTTP_OK).await
            }
            Err(OtaError::NotImage) => {
                self.fail();
                respond(socket, HTTP_BAD_REQUEST).await
            }
            Err(OtaError::Write) => {
                self.update.abort();
                self.update.set_state(OtaState::Failed, 100, Some("ota_write"));
                respond(socket, HTTP_INTERNAL_ERROR).await
            }
        }
    }

    /// 处理正文开头已经缓冲的字节。
    fn consume_body(
        &mut self,
        initial: &[u8],
        received: &mut u32,
        reported: &mut u32,
        length: u32,
    ) -> Result<(), u16> {
        if initial.is_empty() {
            return Ok(());
        }
        if initial[0] != IMAGE_MAGIC {
            // 非 ESP-IDF app 镜像。
            return Err(HTTP_BAD_REQUEST);
        }
        if (initial.len() as u32) > length {
            return Err(HTTP_BAD_REQUEST);
        }
        let mut cursor = 0usize;
        while cursor < initial.len() {
            let take = (initial.len() - cursor).min(PROGRESS_STEP as usize);
            if self.update.write(&initial[cursor..cursor + take]).is_err() {
                return Err(HTTP_INTERNAL_ERROR);
            }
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
        self.update.set_state(OtaState::Failed, 0, Some("ota_rejected"));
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
        HTTP_INTERNAL_ERROR => "Internal Server Error",
        _ => "Error",
    };
    let mut head: heapless::String<96> = heapless::String::new();
    let _ = write!(
        head,
        "HTTP/1.1 {code} {reason}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    );
    socket.write(head.as_bytes()).await.map_err(|_| ())?;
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
            token = bearer(value).map(alloc::string::String::from);
        } else if name.eq_ignore_ascii_case("content-length") {
            content_length = value.parse::<u32>().ok();
        }
    }

    if method != "POST" {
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
