//! 配网热点的 DHCPv4 报文与异常输入回归测试。

use thermal_core::dhcp::{dhcp_reply, AP_IPV4, CLIENT_IPV4};

const ZERO: [u8; 4] = [0; 4];
const BROADCAST: [u8; 4] = [255; 4];
const XID: [u8; 4] = [0xa5, 0x12, 0x34, 0x56];
const MAC: [u8; 6] = [2, 1, 2, 3, 4, 5];

fn boot_request(ciaddr: [u8; 4], flags: u16, options: &[u8]) -> Vec<u8> {
    let mut packet = vec![0; 240];
    packet[..4].copy_from_slice(&[1, 1, 6, 0]);
    packet[4..8].copy_from_slice(&XID);
    packet[8..10].copy_from_slice(&7u16.to_be_bytes());
    packet[10..12].copy_from_slice(&flags.to_be_bytes());
    packet[12..16].copy_from_slice(&ciaddr);
    packet[28..34].copy_from_slice(&MAC);
    packet[236..].copy_from_slice(&[99, 130, 83, 99]);
    packet.extend_from_slice(options);
    packet
}

fn assert_silent(packet: &[u8]) {
    let mut reply = [0xa5; 300];
    assert_eq!(dhcp_reply(packet, &mut reply), None, "{packet:?}");
    assert_eq!(reply, [0xa5; 300]);
}

fn assert_reply(
    packet: &[u8],
    destination: [u8; 4],
    ciaddr: [u8; 4],
    message: u8,
    client_id: &[u8],
) -> [u8; 300] {
    let mut actual = [0xa5; 300];
    assert_eq!(dhcp_reply(packet, &mut actual), Some(destination));

    let mut expected = [0; 300];
    expected[..4].copy_from_slice(&[2, 1, 6, 0]);
    expected[4..8].copy_from_slice(&XID);
    expected[10] = packet[10] & 0x80;
    expected[12..16].copy_from_slice(&ciaddr);
    expected[28..44].copy_from_slice(&packet[28..44]);
    expected[236..240].copy_from_slice(&[99, 130, 83, 99]);
    expected[240..249].copy_from_slice(&[53, 1, message, 54, 4, 192, 168, 4, 1]);
    let mut end = 249;
    if message != 6 {
        expected[16..20].copy_from_slice(&[192, 168, 4, 2]);
        // 无选项 3 或 6：即便请求方询问，也不宣告路由/DNS。
        expected[249..261].copy_from_slice(&[51, 4, 0, 0, 14, 16, 1, 4, 255, 255, 255, 0]);
        end = 261;
    }
    if !client_id.is_empty() {
        expected[end..end + 2].copy_from_slice(&[61, client_id.len() as u8]);
        end += 2;
        expected[end..end + client_id.len()].copy_from_slice(client_id);
        end += client_id.len();
    }
    expected[end] = 255;
    assert_eq!(actual, expected);
    actual
}

#[test]
fn discover_offers_fixed_address_and_zero_pads_to_300_bytes() {
    assert_eq!(AP_IPV4, [192, 168, 4, 1]);
    assert_eq!(CLIENT_IPV4, [192, 168, 4, 2]);
    // 选项值内的 255 和 0 不是 END/PAD；结束后即使有数据，也不再当作选项。
    let options = [
        0, 53, 1, 1, 0, 55, 3, 1, 3, 6, 200, 2, 255, 0, 0, 255, 54, 4, 1, 1, 1, 1,
    ];
    for flags in [0, 0xfffe] {
        let packet = boot_request(ZERO, flags, &options);
        assert_reply(&packet, BROADCAST, ZERO, 2, &[]);
    }
}

#[test]
fn selecting_and_init_reboot_acknowledge_fixed_address() {
    for options in [
        [53, 1, 3, 50, 4, 192, 168, 4, 2, 54, 4, 192, 168, 4, 1, 255].as_slice(),
        &[53, 1, 3, 50, 4, 192, 168, 4, 2, 255],
    ] {
        let packet = boot_request(ZERO, 0, options);
        assert_reply(&packet, BROADCAST, ZERO, 5, &[]);
    }
}

#[test]
fn renew_or_rebind_ack_copies_ciaddr_and_unicasts() {
    for flags in [0, 0x8000] {
        let packet = boot_request(CLIENT_IPV4, flags, &[53, 1, 3, 255]);
        assert_reply(&packet, CLIENT_IPV4, CLIENT_IPV4, 5, &[]);
    }
}

#[test]
fn wrong_address_gets_broadcast_nak_without_lease_fields() {
    let wrong_ip = [192, 168, 4, 99];
    let selecting = [53, 1, 3, 50, 4, 192, 168, 4, 99, 54, 4, 192, 168, 4, 1, 255];
    let init_reboot = [53, 1, 3, 50, 4, 10, 0, 0, 2, 255];
    let renew = [53, 1, 3, 255];
    for (ciaddr, options) in [
        (ZERO, selecting.as_slice()),
        (ZERO, init_reboot.as_slice()),
        (wrong_ip, renew.as_slice()),
    ] {
        let packet = boot_request(ciaddr, 0, options);
        assert_reply(&packet, BROADCAST, ZERO, 6, &[]);
    }
}

#[test]
fn client_identifier_is_echoed_byte_for_byte_in_offer_ack_and_nak() {
    let client_id = [255, 0, 52, 13, 0, 255];
    for (kind, ciaddr, destination, reply_ciaddr, message) in [
        (1, ZERO, BROADCAST, ZERO, 2),
        (3, CLIENT_IPV4, CLIENT_IPV4, CLIENT_IPV4, 5),
        (3, AP_IPV4, BROADCAST, ZERO, 6),
    ] {
        let mut options = vec![53, 1, kind, 61, client_id.len() as u8];
        options.extend_from_slice(&client_id);
        options.push(255);
        let mut packet = boot_request(ciaddr, 0, &options);
        // 纯 Client Identifier 的客户端仍可通过事务 ID 和选项 61 匹配响应。
        packet[28..44].fill(0);
        assert_reply(&packet, destination, reply_ciaddr, message, &client_id);
    }
}

#[test]
fn overloaded_options_are_parsed_in_main_file_sname_order() {
    let main = [52, 1, 3, 50, 1, 192, 61, 2, 255, 1, 255];
    let file = [53, 1, 3, 50, 1, 168, 61, 1, 2, 255];
    let sname = [50, 2, 4, 2, 61, 1, 3, 255];
    let mut packet = boot_request(ZERO, 0, &main);
    packet[108..108 + file.len()].copy_from_slice(&file);
    packet[44..44 + sname.len()].copy_from_slice(&sname);
    assert_reply(&packet, BROADCAST, ZERO, 5, &[255, 1, 2, 3]);
}

#[test]
fn other_servers_and_invalid_request_states_are_ignored() {
    for (ciaddr, options) in [
        (
            ZERO,
            [
                53, 1, 3, 50, 4, 192, 168, 4, 2, 54, 4, 192, 168, 4, 254, 255,
            ]
            .as_slice(),
        ),
        (ZERO, &[53, 1, 3, 255]),
        (ZERO, &[53, 1, 3, 54, 4, 192, 168, 4, 1, 255]),
        (CLIENT_IPV4, &[53, 1, 3, 50, 4, 192, 168, 4, 2, 255]),
        (CLIENT_IPV4, &[53, 1, 3, 54, 4, 192, 168, 4, 1, 255]),
        (CLIENT_IPV4, &[53, 1, 1, 255]),
        (ZERO, &[53, 1, 1, 54, 4, 192, 168, 4, 1, 255]),
        (ZERO, &[53, 1, 4, 255]),        // DECLINE
        (CLIENT_IPV4, &[53, 1, 7, 255]), // RELEASE
        (CLIENT_IPV4, &[53, 1, 8, 255]), // INFORM
    ] {
        assert_silent(&boot_request(ciaddr, 0, options));
    }
}

#[test]
fn truncated_and_invalid_headers_are_ignored() {
    let request = boot_request(ZERO, 0, &[53, 1, 1, 55, 3, 1, 3, 6, 255]);
    for len in 0..request.len() {
        assert_silent(&request[..len]);
    }
    // BOOTREPLY、非 Ethernet、无效硬件长度、relay hops、非零 giaddr、错误 cookie。
    for (offset, value) in [(0, 2), (1, 2), (2, 16), (3, 1), (24, 1), (239, 0)] {
        let mut bad = request.clone();
        bad[offset] = value;
        assert_silent(&bad);
    }
}

#[test]
fn malformed_options_are_ignored_without_touching_reply() {
    for options in [
        [255].as_slice(),                           // 无消息类型
        &[53, 1, 1, 0, 0],                          // 无 END（只有 PAD）
        &[53, 1, 1, 201],                           // 无长度
        &[53, 1, 1, 201, 255, 255],                 // 值超出剩余长度
        &[53, 1, 1, 201, 1, 255],                   // 最后的 255 属于值
        &[53, 1, 1, 53, 1, 1, 255],                 // 消息类型重复
        &[53, 2, 1, 3, 255],                        // 消息类型长度错误
        &[53, 1, 1, 50, 3, 192, 168, 4, 255],       // 截断的请求地址
        &[53, 1, 3, 54, 5, 192, 168, 4, 1, 0, 255], // 过长的服务器标识
        &[53, 1, 1, 61, 0, 255],                    // 空的客户端标识
        &[53, 1, 1, 61, 1, 10, 255],                // 客户端标识只有类型
        &[53, 1, 1, 52, 1, 4, 255],                 // 无效的重载位
        &[53, 1, 1, 52, 1, 1, 255],                 // 重载字段没有 END
    ] {
        assert_silent(&boot_request(ZERO, 0, options));
    }
}

#[test]
fn malformed_overloaded_fields_are_ignored() {
    let main = [53, 1, 1, 52, 1, 1, 255];
    for file in [
        [255, 1].as_slice(),                     // END 后非 PAD
        &[52, 1, 2, 255],                        // 不能嵌套重载
        &[53, 1, 1, 255],                        // 第二个消息类型
        &[50, 1, 192, 50, 4, 168, 4, 2, 0, 255], // 拼接后地址超过四字节
    ] {
        let mut packet = boot_request(ZERO, 0, &main);
        packet[108..108 + file.len()].copy_from_slice(file);
        assert_silent(&packet);
    }
    let mut crosses_boundary = boot_request(ZERO, 0, &main);
    crosses_boundary[233..236].copy_from_slice(&[200, 2, 1]);
    assert_silent(&crosses_boundary);
}

#[test]
fn client_identifier_capacity_reserves_end_byte_in_all_reply_forms() {
    for (kind, ciaddr, message, capacity) in [(1, ZERO, 2, 36), (3, AP_IPV4, 6, 48)] {
        let client_id = vec![0xff; capacity];
        let mut options = vec![53, 1, kind, 61, capacity as u8];
        options.extend_from_slice(&client_id);
        options.push(255);
        let packet = boot_request(ciaddr, 0, &options);
        let reply = assert_reply(&packet, BROADCAST, ZERO, message, &client_id);
        assert_eq!(reply[299], 255);

        options[4] += 1;
        options.push(255);
        assert_silent(&boot_request(ciaddr, 0, &options));
    }
}
