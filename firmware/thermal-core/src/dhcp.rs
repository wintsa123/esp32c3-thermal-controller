//! 配网热点的单客户端 DHCPv4 纯逻辑，不保存租约状态。

/// 热点自身的 IPv4 地址，也是 DHCP Server Identifier。
pub const AP_IPV4: [u8; 4] = [192, 168, 4, 1];
/// 热点唯一分配的 IPv4 地址；客户端数量由 Wi-Fi 层限制。
pub const CLIENT_IPV4: [u8; 4] = [192, 168, 4, 2];

const ZERO: [u8; 4] = [0; 4];
const BROADCAST: [u8; 4] = [255; 4];
const MAGIC: [u8; 4] = [99, 130, 83, 99];
const OPTIONS_START: usize = 240;
const REPLY_SIZE: usize = 300;
const PAD: u8 = 0;
const END: u8 = 255;
const REQUESTED_IP: u8 = 50;
const OVERLOAD: u8 = 52;
const MESSAGE_TYPE: u8 = 53;
const SERVER_ID: u8 = 54;
const CLIENT_ID: u8 = 61;
const DISCOVER: u8 = 1;
const OFFER: u8 = 2;
const REQUEST: u8 = 3;
const ACK: u8 = 5;
const NAK: u8 = 6;
const COMMON_OPTIONS_LEN: usize = 3 + 6; // 消息类型和服务器标识
                                         // 选项 51：3,600 秒；选项 1：/24。不发布默认路由或 DNS。
const LEASE_OPTIONS: [u8; 12] = [51, 4, 0, 0, 14, 16, 1, 4, 255, 255, 255, 0];
const MAX_CLIENT_ID_LEN: usize = REPLY_SIZE - OPTIONS_START - COMMON_OPTIONS_LEN - 2 - 1;

/// 构造完整的 300 字节 OFFER、ACK 或 NAK，并返回目的 IPv4 地址。
///
/// 畸形报文、其他服务器的请求、非租约消息及无法原样回显客户端标识的请求返回
/// `None`，且不修改 `reply`。只服务本地热点，不支持 DHCP 中继。
pub fn dhcp_reply(request: &[u8], reply: &mut [u8; REPLY_SIZE]) -> Option<[u8; 4]> {
    // 仅接收直连 Ethernet BOOTREQUEST；检查 cookie 也保证后续固定头字段可读。
    if request.get(..4)? != [1, 1, 6, 0]
        || request.get(24..28)? != ZERO
        || request.get(236..OPTIONS_START)? != MAGIC
    {
        return None;
    }
    let options = RequestOptions::parse(request)?;
    let ciaddr: [u8; 4] = request[12..16].try_into().ok()?;
    let requested_ip = options.requested_ip.fixed()?;
    let server_id = options.server_id.fixed()?;
    let response_type = match (options.message_type?, ciaddr, requested_ip, server_id) {
        (DISCOVER, ZERO, _, None) => OFFER,
        // SELECTING 只回应选中本机的请求；INIT-REBOOT 不应带服务器标识。
        (REQUEST, ZERO, Some(ip), Some(AP_IPV4) | None) => lease_response(ip),
        // RENEWING / REBINDING 用 ciaddr，不应再带选项 50 或 54。
        (REQUEST, ip, None, None) if ip != ZERO => lease_response(ip),
        _ => return None,
    };
    let lease_options: &[u8] = if response_type == NAK {
        &[]
    } else {
        &LEASE_OPTIONS
    };
    let client_id = options.client_id.as_slice();
    let client_id_len = match client_id.len() {
        0 => 0,
        1 => return None, // RFC 2132 §9.14：至少两字节（类型及标识）。
        len => len + 2,
    };
    // RFC 6842：必须原样回显选项 61；固定帧装不下时不回截断的标识。
    if OPTIONS_START + COMMON_OPTIONS_LEN + lease_options.len() + client_id_len + 1 > REPLY_SIZE {
        return None;
    }

    reply.fill(PAD);
    reply[..4].copy_from_slice(&[2, 1, 6, 0]); // Ethernet BOOTREPLY
    reply[4..8].copy_from_slice(&request[4..8]); // xid
    reply[10] = request[10] & 0x80; // flags：保留 B 位，忽略保留位。
    if response_type == ACK {
        reply[12..16].copy_from_slice(&ciaddr);
    }
    if response_type != NAK {
        reply[16..20].copy_from_slice(&CLIENT_IPV4); // yiaddr
    }
    reply[28..44].copy_from_slice(&request[28..44]); // chaddr
    reply[236..OPTIONS_START].copy_from_slice(&MAGIC);

    let opts = &mut reply[OPTIONS_START..];
    opts[..3].copy_from_slice(&[MESSAGE_TYPE, 1, response_type]);
    opts[3..5].copy_from_slice(&[SERVER_ID, 4]);
    opts[5..COMMON_OPTIONS_LEN].copy_from_slice(&AP_IPV4);
    let lease_end = COMMON_OPTIONS_LEN + lease_options.len();
    opts[COMMON_OPTIONS_LEN..lease_end].copy_from_slice(lease_options);
    let end = lease_end + client_id_len;
    if client_id_len != 0 {
        opts[lease_end..lease_end + 2].copy_from_slice(&[CLIENT_ID, client_id.len() as u8]);
        opts[lease_end + 2..end].copy_from_slice(client_id);
    }
    opts[end] = END;

    // RFC 2131 §4.1：已有地址的 ACK 单播；直连 NAK 总广播。初次分配时
    // UDP 层无法按 chaddr 指定链路层单播目的地，因此回退为有限广播。
    Some(if response_type == ACK && ciaddr != ZERO {
        ciaddr
    } else {
        BROADCAST
    })
}

fn lease_response(ip: [u8; 4]) -> u8 {
    // AP 仅有一个可分配地址；由本 AP 服务的客户端不应沿用其他地址。
    if ip == CLIENT_IPV4 {
        ACK
    } else {
        NAK
    }
}

#[derive(Default)]
struct RequestOptions {
    message_type: Option<u8>,
    overload: Option<u8>,
    requested_ip: Fragments<4>,
    server_id: Fragments<4>,
    client_id: Fragments<MAX_CLIENT_ID_LEN>,
}

impl RequestOptions {
    fn parse(request: &[u8]) -> Option<Self> {
        let mut opts = Self::default();
        opts.read_field(request.get(OPTIONS_START..)?, true)?;
        let overload = opts.overload.unwrap_or(0);
        // RFC 2131 / 3396：拼接时按主区、file、sname 的顺序，而非字段偏移顺序。
        if overload & 1 != 0 {
            opts.read_field(request.get(108..236)?, false)?;
        }
        if overload & 2 != 0 {
            opts.read_field(request.get(44..108)?, false)?;
        }
        Some(opts)
    }

    fn read_field(&mut self, mut bytes: &[u8], primary: bool) -> Option<()> {
        loop {
            let (&code, rest) = bytes.split_first()?;
            bytes = rest;
            match code {
                PAD => continue,
                // 主区忽略 END 之后的数据；重载字段则必须用 PAD 补满。
                END => return (primary || rest.iter().all(|&b| b == PAD)).then_some(()),
                _ => {}
            }
            let (&len, rest) = bytes.split_first()?;
            let (value, remaining) = rest.split_at_checked(usize::from(len))?;
            bytes = remaining;
            match (code, value) {
                (MESSAGE_TYPE, [value]) if self.message_type.is_none() => {
                    self.message_type = Some(*value);
                }
                (OVERLOAD, [value @ 1..=3]) if primary && self.overload.is_none() => {
                    self.overload = Some(*value);
                }
                (MESSAGE_TYPE | OVERLOAD, _) => return None,
                (REQUESTED_IP, _) => self.requested_ip.append(value)?,
                (SERVER_ID, _) => self.server_id.append(value)?,
                (CLIENT_ID, _) => self.client_id.append(value)?,
                _ => {}
            }
        }
    }
}

// 只拼接本热点关心的选项；固定上限既防止溢出，也能检测过长或重复的地址。
struct Fragments<const N: usize> {
    bytes: [u8; N],
    len: usize,
}

impl<const N: usize> Default for Fragments<N> {
    fn default() -> Self {
        Self {
            bytes: [0; N],
            len: 0,
        }
    }
}

impl<const N: usize> Fragments<N> {
    fn append(&mut self, value: &[u8]) -> Option<()> {
        if value.is_empty() {
            return None;
        }
        let end = self.len + value.len();
        self.bytes.get_mut(self.len..end)?.copy_from_slice(value);
        self.len = end;
        Some(())
    }

    fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    fn fixed(&self) -> Option<Option<[u8; N]>> {
        match self.len {
            0 => Some(None),
            len if len == N => Some(Some(self.bytes)),
            _ => None,
        }
    }
}
