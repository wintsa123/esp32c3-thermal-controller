//! BLE 写/读分帧、快照命令、UART 行命令、CONTROL 与 Wi-Fi 对象解析。

mod common;

use common::CONFIG_EXAMPLE;
use thermal_core::config::{ConfigError, DeviceConfig};
use thermal_core::protocol::{
    check_snapshot, parse_control, parse_uart_line, parse_wifi_credentials, read_frame, ControlOp,
    FrameError, RebootMode, RebootSchedule, UartCommand, WriteAssembler, WriteProgress, ATT_WRITE_MAX,
    CHUNK_MAX, CMD_SNAPSHOT, READ_LAST, READ_MORE, UART_ERR_COMMAND, UART_ERR_EXECUTION,
    UART_OK_DOWNLOAD, WRITE_DATA, WRITE_START,
};

#[test]
fn contract_constants() {
    assert_eq!(WRITE_START, 0x01);
    assert_eq!(WRITE_DATA, 0x02);
    assert_eq!(CMD_SNAPSHOT, 0x03);
    assert_eq!(READ_MORE, 0x04);
    assert_eq!(READ_LAST, 0x05);
    assert_eq!(ATT_WRITE_MAX, 20);
    assert_eq!(CHUNK_MAX, 19);
    assert_eq!(UART_OK_DOWNLOAD, "OK DOWNLOAD GPIO9=LOW RESET\r\n");
    assert_eq!(UART_ERR_COMMAND, "ERR COMMAND\r\n");
    assert_eq!(UART_ERR_EXECUTION, "ERR EXECUTION\r\n");
}

fn start_frame(len: usize) -> [u8; 3] {
    let bytes = (len as u16).to_le_bytes();
    [WRITE_START, bytes[0], bytes[1]]
}

#[test]
fn write_assembler_completes_multi_chunk_transaction() {
    let json = r#"{"schemaVersion":1,"op":"ota.authorize"}"#;
    assert!(json.len() > CHUNK_MAX);
    let mut assembler = WriteAssembler::new(256);
    assert_eq!(
        assembler.push(&start_frame(json.len())),
        Ok(WriteProgress::Incomplete)
    );
    assert!(assembler.message().is_none());

    let bytes = json.as_bytes();
    let mut offset = 0;
    while offset < bytes.len() {
        let take = core::cmp::min(CHUNK_MAX, bytes.len() - offset);
        let mut frame = Vec::with_capacity(take + 1);
        frame.push(WRITE_DATA);
        frame.extend_from_slice(&bytes[offset..offset + take]);
        assert!(frame.len() <= ATT_WRITE_MAX);
        let progress = assembler.push(&frame).expect("分片应被接受");
        offset += take;
        if offset < bytes.len() {
            assert_eq!(progress, WriteProgress::Incomplete);
        } else {
            assert_eq!(progress, WriteProgress::Complete);
        }
    }
    assert_eq!(assembler.message(), Some(json));
}

#[test]
fn write_assembler_single_19_byte_chunk_is_allowed() {
    let json = "x".repeat(CHUNK_MAX);
    let mut assembler = WriteAssembler::new(256);
    assembler
        .push(&start_frame(json.len()))
        .expect("起始片合法");
    let mut frame = vec![WRITE_DATA];
    frame.extend_from_slice(json.as_bytes());
    assert_eq!(frame.len(), ATT_WRITE_MAX);
    assert_eq!(assembler.push(&frame), Ok(WriteProgress::Complete));
    assert_eq!(assembler.message(), Some(json.as_str()));
}

#[test]
fn write_assembler_rejects_frame_shape_errors() {
    let mut assembler = WriteAssembler::new(4096);
    assert_eq!(assembler.push(&[]), Err(FrameError::Empty));

    let mut oversize = vec![WRITE_DATA; ATT_WRITE_MAX + 1];
    oversize[0] = WRITE_DATA;
    assert_eq!(assembler.push(&oversize), Err(FrameError::TooLong));

    // 0x01 必须恰好 3 字节
    assert_eq!(
        assembler.push(&[WRITE_START, 4, 0, 0]),
        Err(FrameError::BadLength)
    );
    assert_eq!(assembler.push(&[WRITE_START, 4]), Err(FrameError::BadLength));

    // 声明长度为 0
    assert_eq!(assembler.push(&start_frame(0)), Err(FrameError::BadLength));

    // 0x02 至少 2 字节
    assembler.push(&start_frame(4)).expect("起始片合法");
    assert_eq!(assembler.push(&[WRITE_DATA]), Err(FrameError::BadLength));

    // 未知类型
    let mut assembler = WriteAssembler::new(4096);
    assert_eq!(assembler.push(&[0x09, 1]), Err(FrameError::BadType));
    assert_eq!(assembler.push(&[CMD_SNAPSHOT]), Err(FrameError::BadType));
}

#[test]
fn write_assembler_enforces_declared_length() {
    // 声明长度超过特征上限
    let mut assembler = WriteAssembler::new(256);
    assert_eq!(assembler.push(&start_frame(257)), Err(FrameError::TooLong));

    // 未收到起始片就发数据
    let mut assembler = WriteAssembler::new(256);
    assert_eq!(
        assembler.push(&[WRITE_DATA, b'n']),
        Err(FrameError::NotStarted)
    );

    // 拼接长度超出声明长度
    let mut assembler = WriteAssembler::new(256);
    assembler.push(&start_frame(2)).expect("起始片合法");
    assert_eq!(
        assembler.push(&[WRITE_DATA, b'n', b'u', b'l']),
        Err(FrameError::LengthMismatch)
    );

    // 声明长度大于实际分片：一直 Incomplete，不会 Complete
    let mut assembler = WriteAssembler::new(256);
    assembler.push(&start_frame(5)).expect("起始片合法");
    assert_eq!(
        assembler.push(&[WRITE_DATA, b'n', b'u']),
        Ok(WriteProgress::Incomplete)
    );
    assert!(assembler.message().is_none());
}

#[test]
fn write_assembler_rejects_out_of_order_and_bad_utf8() {
    let mut assembler = WriteAssembler::new(64);
    assembler.push(&start_frame(4)).expect("起始片合法");
    assert_eq!(
        assembler.push(&[WRITE_DATA, b'n', b'u', b'l', b'l']),
        Ok(WriteProgress::Complete)
    );
    assert_eq!(
        assembler.push(&[WRITE_DATA, b'x']),
        Err(FrameError::OutOfOrder)
    );
    // 错误后事务已清空，从头重试
    assert_eq!(assembler.push(&[WRITE_DATA, b'x']), Err(FrameError::NotStarted));

    // 非法 UTF-8 → BadType，并清空
    let mut assembler = WriteAssembler::new(64);
    assembler.push(&start_frame(2)).expect("起始片合法");
    assert_eq!(
        assembler.push(&[WRITE_DATA, 0xFF, 0xFE]),
        Err(FrameError::BadType)
    );
    assert!(assembler.message().is_none());
    assert_eq!(
        assembler.push(&[WRITE_DATA, b'x']),
        Err(FrameError::NotStarted)
    );
}

#[test]
fn write_assembler_reset_and_restart() {
    let mut assembler = WriteAssembler::new(64);
    assembler.push(&start_frame(4)).expect("起始片合法");
    assembler.push(&[WRITE_DATA, b'n', b'u']).expect("合法分片");
    assembler.reset();
    assert!(assembler.message().is_none());
    assert_eq!(
        assembler.push(&[WRITE_DATA, b'l']),
        Err(FrameError::NotStarted)
    );

    // 新的 0x01 清除未完成事务
    let mut assembler = WriteAssembler::new(64);
    assembler.push(&start_frame(4)).expect("起始片合法");
    assembler.push(&[WRITE_DATA, b'n', b'u']).expect("合法分片");
    assembler.push(&start_frame(4)).expect("新事务起始片合法");
    assert_eq!(
        assembler.push(&[WRITE_DATA, b'n', b'u', b'l', b'l']),
        Ok(WriteProgress::Complete)
    );
    assert_eq!(assembler.message(), Some("null"));

    // 完整事务后重新开始
    assembler.push(&start_frame(2)).expect("起始片合法");
    assert_eq!(assembler.push(&[WRITE_DATA, b'{', b'}']), Ok(WriteProgress::Complete));
    assert_eq!(assembler.message(), Some("{}"));
}

#[test]
fn write_assembler_accepts_config_and_control_limits() {
    let mut assembler = WriteAssembler::new(4096);
    assert_eq!(
        assembler.push(&start_frame(4096)),
        Ok(WriteProgress::Incomplete)
    );
    let mut assembler = WriteAssembler::new(4096);
    assert_eq!(assembler.push(&start_frame(4097)), Err(FrameError::TooLong));
    let mut assembler = WriteAssembler::new(256);
    assert_eq!(assembler.push(&start_frame(256)), Ok(WriteProgress::Incomplete));
}

#[test]
fn config_json_survives_the_write_transaction() {
    // 真实配置 JSON（逐字来自协议示例）走完整写分帧，再交给配置解析器。
    let bytes = CONFIG_EXAMPLE.as_bytes();
    let mut assembler = WriteAssembler::new(4096);
    assert_eq!(
        assembler.push(&start_frame(bytes.len())),
        Ok(WriteProgress::Incomplete)
    );
    let mut offset = 0;
    while offset < bytes.len() {
        let take = core::cmp::min(CHUNK_MAX, bytes.len() - offset);
        let mut frame = Vec::with_capacity(take + 1);
        frame.push(WRITE_DATA);
        frame.extend_from_slice(&bytes[offset..offset + take]);
        let progress = assembler.push(&frame).expect("分片应被接受");
        offset += take;
        if offset == bytes.len() {
            assert_eq!(progress, WriteProgress::Complete);
        }
    }
    let json = assembler.message().expect("事务应完成");
    let parsed = DeviceConfig::from_json(json).expect("分帧结果应是合法配置");
    assert_eq!(parsed, DeviceConfig::defaults());
    // 再序列化（紧凑形式）后仍必须等价
    let canonical = parsed.to_json().expect("可序列化");
    assert_eq!(
        DeviceConfig::from_json(&canonical).expect("自身输出可解析"),
        parsed
    );
}

#[test]
fn status_json_round_trips_through_read_framing() {
    let report = thermal_core::status::StatusReport::new();
    let json = report.to_json().expect("状态可序列化");
    let bytes = json.as_bytes();

    let mut reassembled = Vec::new();
    let mut offset = 0;
    let mut frames = 0usize;
    loop {
        let (last, frame) = read_frame(bytes, offset).expect("在范围内应有帧");
        frames += 1;
        assert!(!frame.is_empty());
        assert!(frame.len() <= CHUNK_MAX);
        reassembled.extend_from_slice(frame.as_slice());
        offset += frame.len();
        if last {
            break;
        }
    }
    assert_eq!(reassembled, bytes);
    assert_eq!(frames, bytes.len().div_ceil(CHUNK_MAX));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&reassembled).expect("重组后是合法 JSON"),
        serde_json::from_str::<serde_json::Value>(&json).expect("原 JSON 合法")
    );
}

#[test]
fn snapshot_command_is_single_byte_only() {    assert_eq!(check_snapshot(&[CMD_SNAPSHOT]), Ok(()));
    assert_eq!(check_snapshot(&[]), Err(FrameError::Empty));
    assert_eq!(check_snapshot(&[0x01]), Err(FrameError::BadType));
    assert_eq!(check_snapshot(&[0x00]), Err(FrameError::BadType));
    assert_eq!(check_snapshot(&[CMD_SNAPSHOT, 0x00]), Err(FrameError::TooLong));
}

#[test]
fn read_framing_splits_at_19_bytes() {
    let json = "y".repeat(40);
    let bytes = json.as_bytes();

    let (last, frame) = read_frame(bytes, 0).expect("第一帧");
    assert!(!last);
    assert_eq!(frame.len(), CHUNK_MAX);
    assert_eq!(frame.as_slice(), &bytes[..CHUNK_MAX]);

    let (last, frame) = read_frame(bytes, CHUNK_MAX).expect("第二帧");
    assert!(!last);
    assert_eq!(frame.len(), CHUNK_MAX);
    assert_eq!(frame.as_slice(), &bytes[CHUNK_MAX..CHUNK_MAX * 2]);

    let (last, frame) = read_frame(bytes, CHUNK_MAX * 2).expect("末帧");
    assert!(last);
    assert_eq!(frame.len(), 2);
    assert_eq!(frame.as_slice(), &bytes[CHUNK_MAX * 2..]);
}

#[test]
fn read_framing_boundaries() {
    let exact = "z".repeat(CHUNK_MAX);
    let (last, frame) = read_frame(exact.as_bytes(), 0).expect("单帧");
    assert!(last);
    assert_eq!(frame.len(), CHUNK_MAX);

    let one = b"{}";
    let (last, frame) = read_frame(one, 0).expect("单字节帧");
    assert!(last);
    assert_eq!(frame.as_slice(), b"{}");

    assert!(read_frame(b"{}", 2).is_none());
    assert!(read_frame(b"{}", 99).is_none());
    assert!(read_frame(b"", 0).is_none());
    assert!(read_frame(b"", 1).is_none());
}

#[test]
fn uart_line_parsing() {
    assert_eq!(parse_uart_line("DOWNLOAD\r\n"), UartCommand::Download);
    assert_eq!(parse_uart_line("DOWNLOAD\n"), UartCommand::Download);
    assert_eq!(parse_uart_line("DOWNLOAD\r"), UartCommand::Download);

    assert_eq!(parse_uart_line(""), UartCommand::Empty);
    assert_eq!(parse_uart_line("\r\n"), UartCommand::Empty);
    assert_eq!(parse_uart_line("\n"), UartCommand::Empty);
    assert_eq!(parse_uart_line("\r"), UartCommand::Empty);
}

#[test]
fn uart_line_rejects_invalid_lines() {
    for line in [
        "download\r\n",
        "Download\r\n",
        "DOWNLOAD",
        "DOWNLOA\r\n",
        "DOWNLOAD \r\n",
        " DOWNLOAD\r\n",
        "DOWNLOAD 2\r\n",
        "DOWNLOAD\r\n\r\n",
        "DOWN\rLOAD\n",
        "下载\r\n",
        "DOWNLOAD\x0b\r\n",
        "\r\nDOWNLOAD\r\n",
    ] {
        assert_eq!(
            parse_uart_line(line),
            UartCommand::Invalid,
            "应拒绝 {line:?}"
        );
    }
}

#[test]
fn control_rename_and_authorize() {
    assert_eq!(
        parse_control(r#"{"schemaVersion":1,"op":"rename","name":"温控器"}"#),
        Ok(ControlOp::Rename(String::from("温控器")))
    );
    assert_eq!(
        parse_control(r#"{"schemaVersion":1,"op":"ota.authorize"}"#),
        Ok(ControlOp::OtaAuthorize)
    );
    assert_eq!(
        parse_control(r#"{"schemaVersion":1,"op":"rename","name":"a"}"#),
        Ok(ControlOp::Rename(String::from("a")))
    );
    assert_eq!(
        parse_control(&format!(
            r#"{{"schemaVersion":1,"op":"rename","name":"{}"}}"#,
            "温".repeat(24)
        )),
        Ok(ControlOp::Rename("温".repeat(24)))
    );
}

#[test]
fn control_reboot_and_schedule() {
    assert_eq!(
        parse_control(r#"{"schemaVersion":1,"op":"system.reboot"}"#),
        Ok(ControlOp::Reboot)
    );
    assert_eq!(
        parse_control(
            r#"{"schemaVersion":1,"op":"reboot.schedule","enabled":true,"mode":"daily","weekday":0,"hour":3,"minute":30,"delaySeconds":3600}"#
        ),
        Ok(ControlOp::SetRebootSchedule(RebootSchedule {
            enabled: true,
            mode: RebootMode::Daily,
            weekday: 0,
            hour: 3,
            minute: 30,
            delay_seconds: 3600,
        }))
    );
    assert_eq!(
        parse_control(
            r#"{"schemaVersion":1,"op":"reboot.schedule","enabled":false,"mode":"weekly","weekday":6,"hour":0,"minute":0,"delaySeconds":604800}"#
        ),
        Ok(ControlOp::SetRebootSchedule(RebootSchedule {
            enabled: false,
            mode: RebootMode::Weekly,
            weekday: 6,
            hour: 0,
            minute: 0,
            delay_seconds: 604800,
        }))
    );

    for json in [
        r#"{"schemaVersion":1,"op":"reboot.schedule","enabled":true,"hour":3,"minute":0,"delaySeconds":60}"#,
        r#"{"schemaVersion":1,"op":"reboot.schedule","enabled":true,"mode":"monthly","weekday":0,"hour":3,"minute":0,"delaySeconds":60}"#,
        r#"{"schemaVersion":1,"op":"reboot.schedule","enabled":true,"mode":"daily","weekday":7,"hour":3,"minute":0,"delaySeconds":60}"#,
        r#"{"schemaVersion":1,"op":"reboot.schedule","enabled":true,"mode":"daily","weekday":0,"hour":24,"minute":0,"delaySeconds":60}"#,
        r#"{"schemaVersion":1,"op":"reboot.schedule","enabled":true,"mode":"daily","weekday":0,"hour":3,"minute":60,"delaySeconds":60}"#,
        r#"{"schemaVersion":1,"op":"reboot.schedule","enabled":true,"mode":"daily","weekday":0,"hour":3,"minute":0,"delaySeconds":0}"#,
        r#"{"schemaVersion":1,"op":"reboot.schedule","enabled":true,"mode":"daily","weekday":0,"hour":3,"minute":0,"delaySeconds":1209601}"#,
        r#"{"schemaVersion":1,"op":"reboot.schedule","enabled":true,"mode":"daily","weekday":0,"hour":3,"minute":0,"delaySeconds":60,"extra":1}"#,
        r#"{"schemaVersion":2,"op":"system.reboot"}"#,
    ] {
        assert!(parse_control(json).is_err(), "应拒绝 CONTROL 对象 {json}");
    }
}

#[test]
fn control_rejects_invalid_objects() {
    for json in [
        r#"{"schemaVersion":1,"op":"unknown"}"#,
        r#"{"schemaVersion":1}"#,
        r#"{"schemaVersion":2,"op":"ota.authorize"}"#,
        r#"{"op":"ota.authorize"}"#,
        r#"{"schemaVersion":1,"op":"ota.authorize","name":"x"}"#,
        r#"{"schemaVersion":1,"op":"rename"}"#,
        r#"{"schemaVersion":1,"op":"rename","name":""}"#,
        r#"{"schemaVersion":1,"op":"rename","name":123}"#,
        r#"{"schemaVersion":1,"op":"rename","name":"x","extra":1}"#,
        r#"{"schemaVersion":"1","op":"ota.authorize"}"#,
        r#"[]"#,
        r#"null"#,
        r#"not json"#,
        r#"{"schemaVersion":1,"op":"rename","name":"aaaa","name":"bbbb"}"#,
    ] {
        assert!(
            parse_control(json).is_err(),
            "应拒绝 CONTROL 对象 {json}"
        );
    }

    // 25 个字符
    assert_eq!(
        parse_control(&format!(
            r#"{{"schemaVersion":1,"op":"rename","name":"{}"}}"#,
            "a".repeat(25)
        )),
        Err(ConfigError::DeviceName)
    );
    // 空名
    assert_eq!(
        parse_control(r#"{"schemaVersion":1,"op":"rename","name":""}"#),
        Err(ConfigError::DeviceName)
    );
    // 超长（> 256 字节）
    let long = format!(
        r#"{{"schemaVersion":1,"op":"rename","name":"{}"}}"#,
        "a".repeat(300)
    );
    assert!(long.len() > 256);
    assert_eq!(parse_control(&long), Err(ConfigError::ControlOp));
}

#[test]
fn wifi_credentials_parsing() {
    assert_eq!(
        parse_wifi_credentials(r#"{"ssid":"home","password":"secret12"}"#),
        Ok(thermal_core::protocol::WifiCredentials {
            ssid: String::from("home"),
            password: String::from("secret12"),
        })
    );
    // 空密码允许（开放网络），但字段必须存在
    assert_eq!(
        parse_wifi_credentials(r#"{"ssid":"home","password":""}"#),
        Ok(thermal_core::protocol::WifiCredentials {
            ssid: String::from("home"),
            password: String::new(),
        })
    );
    // 字段顺序无关
    assert!(parse_wifi_credentials(r#"{"password":"password1","ssid":"s"}"#).is_ok());
    // 32 字节 SSID 合法
    let ssid = "s".repeat(32);
    assert!(parse_wifi_credentials(&format!(
        r#"{{"ssid":"{ssid}","password":"password1"}}"#
    ))
    .is_ok());
    // 非 ASCII 按字节计：16 个汉字 = 48 字节 → 拒绝
    let wide = "温".repeat(16);
    assert_eq!(
        parse_wifi_credentials(&format!(r#"{{"ssid":"{wide}","password":"password1"}}"#)),
        Err(ConfigError::WifiCredentials)
    );
    // 10 个汉字 = 30 字节 → 合法
    let wide = "温".repeat(10);
    assert!(parse_wifi_credentials(&format!(
        r#"{{"ssid":"{wide}","password":"password1"}}"#
    ))
    .is_ok());

    // WPA2-PSK 口令长度：8 与 63 字节合法，7 与 64 字节非法。
    // 越界口令必须在协议层拦住，否则 `esp-radio` 转换失败会让无线任务
    // 用 `StationConfig::default()`（空 SSID、开放网络）覆盖已连上的路由器配置。
    let p8 = "p".repeat(8);
    assert!(parse_wifi_credentials(&format!(
        r#"{{"ssid":"home","password":"{p8}"}}"#
    ))
    .is_ok());
    let p63 = "p".repeat(63);
    assert!(parse_wifi_credentials(&format!(
        r#"{{"ssid":"home","password":"{p63}"}}"#
    ))
    .is_ok());
    let p7 = "p".repeat(7);
    assert_eq!(
        parse_wifi_credentials(&format!(r#"{{"ssid":"home","password":"{p7}"}}"#)),
        Err(ConfigError::WifiCredentials)
    );
    let p64 = "p".repeat(64);
    assert_eq!(
        parse_wifi_credentials(&format!(r#"{{"ssid":"home","password":"{p64}"}}"#)),
        Err(ConfigError::WifiCredentials)
    );
}

#[test]
fn wifi_credentials_rejections() {
    for json in [
        r#"{"ssid":"home"}"#,
        r#"{"password":"secret12"}"#,
        r#"{"ssid":"","password":"secret12"}"#,
        r#"{"ssid":"home","password":"secret12","extra":1}"#,
        r#"{"schemaVersion":1,"ssid":"home","password":"secret12"}"#,
        r#"{"ssid":"home","password":"secret12""#,
        r#"{"ssid":123,"password":"secret12"}"#,
        r#"[]"#,
        r#"not json"#,
    ] {
        assert!(
            parse_wifi_credentials(json).is_err(),
            "应拒绝 Wi-Fi 对象 {json}"
        );
    }

    // SSID 33 字节
    let ssid = "s".repeat(33);
    assert_eq!(
        parse_wifi_credentials(&format!(r#"{{"ssid":"{ssid}","password":"password1"}}"#)),
        Err(ConfigError::WifiCredentials)
    );
    // 整个 JSON 超过 256 字节
    let password = "p".repeat(300);
    let json = format!(r#"{{"ssid":"home","password":"{password}"}}"#);
    assert!(json.len() > 256);
    assert_eq!(
        parse_wifi_credentials(&json),
        Err(ConfigError::WifiCredentials)
    );
}
