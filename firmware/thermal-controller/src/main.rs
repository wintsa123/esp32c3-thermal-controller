//! ESP32-C3 温控器固件入口（Rust / esp-hal，`no_std`）。
//!
//! # 启动顺序（与 `firmware/INTERFACES.md` 第 3 节、Rev I 交接文档一致）
//!
//! 1. 时钟 + 堆（`esp_alloc`）；
//! 2. **安全默认**：GPIO5（PUMP_EN）、GPIO6（FAN_EN）拉低，蜂鸣器关闭 —— 必须在任何 PWM
//!    初始化之前；
//! 3. UART0 控制台（115200 8N1，救援入口）；
//! 4. flash + 持久化记录 → 读配置（无记录则用协议默认）；
//! 5. LEDC 三路 PWM（频率来自配置，完成后各口释放）；
//! 6. 测速 GPIO 中断、NTC ADC；
//! 7. OTA 首启确认 / 未确认回滚（"最小硬件初始化 + 配置读取"之后）；
//! 8. 主循环：低延迟轮询 UART 行命令 + 每 250 ms 一次本地温控 tick。
//!
//! 温控循环不依赖网络或 BLE；无线相关代码只在 `feature = "radio"` 下编译。

#![no_std]
#![no_main]

extern crate alloc;

mod app;
mod hw;
mod ota;
mod store;

#[cfg(feature = "radio")]
mod radio;

use esp_bootloader_esp_idf::partitions::FlashStorage;
use esp_hal::{
    delay::Delay,
    gpio::{Io, Level, Output, OutputConfig},
    time::Instant,
};
use thermal_core::{DeviceConfig, config::OutputId, protocol};

use app::Shared;
use hw::{
    buzzer::Buzzer,
    ntc::Ntc,
    power::Power,
    pwm::Pwm,
    tach,
    uart::Console,
};

// ESP-IDF 应用描述符。espflash 生成镜像、以及 OTA 镜像描述都需要它；
// 版本号取 `CARGO_PKG_VERSION`（= 1.0.0，与 `thermal_core::FIRMWARE_VERSION` 一致，
// 下方 `const _` 断言保证不会漂移），项目名取 `CARGO_PKG_NAME`。
esp_bootloader_esp_idf::esp_app_desc!();

// no_std 二进制必须有 panic 处理程序。任何 panic 都会停机（安全默认由硬件电平保持：
// EN 低、PWM 释放）。
use panic_halt as _;

/// 温控周期（毫秒）。
const TICK_MS: u64 = 250;
/// 主循环空转间隔（毫秒）。取小值以保证 UART 行命令与 DOWNLOAD 响应及时。
const IDLE_MS: u32 = 2;
/// 堆大小。配置 JSON ≤ 4 KiB、状态 ≤ 1 KiB、OTA 扇区缓冲 4 KiB，64 KiB 余量充足。
const HEAP_SIZE: usize = 64 * 1024;
/// 一次 tick 最多累计的时间（毫秒）：长时间停顿后不要把一个巨大的窗口算进测速。
const MAX_TICK_MS: u32 = 1000;

/// 编译期确认镜像版本号与 `thermal-core` 的固件版本一致。
const _: () = assert!(
    str_eq(env!("CARGO_PKG_VERSION"), thermal_core::FIRMWARE_VERSION),
    "CARGO_PKG_VERSION 与 thermal_core::FIRMWARE_VERSION 不一致"
);

/// `const` 上下文可用的字符串相等比较。
const fn str_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut index = 0;
    while index < a.len() {
        if a[index] != b[index] {
            return false;
        }
        index += 1;
    }
    true
}

#[esp_hal::main]
fn main() -> ! {
    // ---- 0. 堆：thermal-core 的 DeviceConfig / StatusReport 使用 Vec/String ----
    esp_alloc::heap_allocator!(size: HEAP_SIZE);

    let peripherals = esp_hal::init(esp_hal::Config::default());

    // ---- 1. 安全默认：先关电源与蜂鸣器，再动 PWM ----
    let mut power = Power::new(peripherals.GPIO5, peripherals.GPIO6);
    let mut buzzer = Buzzer::new(peripherals.GPIO7);
    power.all_off();
    buzzer.off();

    // ---- 2. UART0 控制台 ----
    // 失败不 panic：温控继续跑，只是没有救援入口（会体现在日志里）。
    let mut console = Console::new(peripherals.UART0, peripherals.GPIO20, peripherals.GPIO21).ok();

    log(
        &mut console,
        format_args!(
            "\r\nthermal-controller {} (esp32c3) 启动\r\n",
            thermal_core::FIRMWARE_VERSION
        ),
    );
    // 上电安全默认的证据：两路 EN 均为低（0）。
    log(
        &mut console,
        format_args!(
            "safe: PUMP_EN={} FAN_EN={}\r\n",
            u8::from(power.pump_on()),
            u8::from(power.fans_on())
        ),
    );

    // ---- 3. flash 与持久化配置 ----
    let mut flash = FlashStorage::new(peripherals.FLASH);
    let storage = match store::Storage::new(&mut flash) {
        Ok(storage) => Some(storage),
        Err(_) => {
            log(&mut console, format_args!("store: 找不到 storage 分区，使用默认配置\r\n"));
            None
        }
    };

    let mut config_from_store = false;
    let config = match storage.as_ref().and_then(|s| s.load_config(&mut flash)) {
        Some(config) => {
            config_from_store = true;
            config
        }
        None => DeviceConfig::defaults(),
    };
    log(
        &mut console,
        format_args!(
            "config: {} ({})\r\n",
            if config_from_store { "已加载" } else { "使用默认值" },
            config.device_name
        ),
    );

    // ---- 4. PWM：频率来自配置，完成后各口释放 ----
    let frequencies = [
        app::frequency_of(&config, OutputId::FanA),
        app::frequency_of(&config, OutputId::FanB),
        app::frequency_of(&config, OutputId::Pump),
    ];
    let mut pwm = match Pwm::new(
        peripherals.LEDC,
        peripherals.GPIO4,
        peripherals.GPIO18,
        peripherals.GPIO19,
        frequencies,
    ) {
        Ok(pwm) => {
            log(
                &mut console,
                format_args!(
                    "pwm: fan_a={}Hz fan_b={}Hz pump={}Hz，各口已释放\r\n",
                    frequencies[0], frequencies[1], frequencies[2]
                ),
            );
            Some(pwm)
        }
        Err(_) => {
            // 频率配置超出 LEDC 可表示范围（配置校验应已拦住）或 LEDC 初始化失败：
            // 保持所有负载断电，并在主循环里报警。
            log(&mut console, format_args!("pwm: 初始化失败，负载保持断电\r\n"));
            None
        }
    };

    // ---- 5. 测速：GPIO 边沿中断（ESP32-C3 无 PCNT，见 hw::tach 顶部注释）----
    let mut io_mux = Io::new(peripherals.IO_MUX);
    io_mux.set_interrupt_handler(tach::tach_interrupt);
    // 顺序固定 fan_a(GPIO0)、fan_b(GPIO10)、pump(GPIO1)，与 app::OUTPUT_ORDER 对齐。
    let mut tach = tach::Tach::new(peripherals.GPIO0, peripherals.GPIO10, peripherals.GPIO1);

    // ---- 6. NTC ----
    let mut ntc = Ntc::new(peripherals.ADC1, peripherals.GPIO3, config.ntc_supply_mv);

    // ---- 7. OTA 首启确认 / 回滚 ----
    // 自检内容：时钟与堆已就绪、EN/蜂鸣器安全默认已生效、配置已读取、PWM 已按配置初始化。
    // 其中只有 PWM 初始化可能失败（其余步骤没有失败路径或失败后仍可运行）。
    let self_check_ok = pwm.is_some();
    match ota::on_boot(&mut flash, self_check_ok) {
        ota::BootOutcome::Confirmed => {
            log(&mut console, format_args!("ota: 新镜像自检通过，已确认有效\r\n"))
        }
        ota::BootOutcome::RolledBack => {
            log(&mut console, format_args!("ota: 自检失败，已标记无效并回滚到上一槽\r\n"))
        }
        ota::BootOutcome::NotPending => {}
        ota::BootOutcome::Unknown => {
            log(&mut console, format_args!("ota: 无有效 otadata 条目（首次上电属正常）\r\n"))
        }
    }

    // ---- 8. 共享状态与主循环 ----
    let mut shared = Shared::new(config);
    shared.hardware_fault = pwm.is_none();

    // GPIO9 只在收到 DOWNLOAD 命令时才驱动（BOOT strapping 脚，平时保持高阻）。
    let mut boot_select = Some(peripherals.GPIO9);

    let delay = Delay::new();
    let start = Instant::now();
    let mut last_tick_ms: u64 = 0;

    loop {
        // UART 行命令（非阻塞，保留 CR/LF 一起交给 thermal-core 判定）
        if let Some(console) = console.as_mut() {
            if let Some(line) = console.poll_line() {
                handle_line(console, &mut boot_select, &line, &delay);
            }
        }

        // 本地温控 tick
        let now_ms = start.elapsed().as_millis();
        if now_ms.saturating_sub(last_tick_ms) >= TICK_MS {
            let elapsed = now_ms.saturating_sub(last_tick_ms).min(MAX_TICK_MS as u64) as u32;
            last_tick_ms = now_ms;

            let mut io = app::Io {
                power: &mut power,
                pwm: &mut pwm,
                buzzer: &mut buzzer,
                ntc: &mut ntc,
                tach: &mut tach,
            };
            app::tick(&mut shared, &mut io, elapsed);

            if shared.should_restart() {
                log(
                    &mut console,
                    format_args!("config: PWM 频率已变更，软件复位使其生效\r\n"),
                );
                delay.delay_millis(20);
                esp_hal::system::software_reset();
            }
        }

        delay.delay_millis(IDLE_MS);
    }
}

/// 处理一行 UART 命令。
///
/// `thermal_core::protocol::parse_uart_line` 要求把行终止符一起传入（`"DOWNLOAD\r\n"` 等），
/// `hw::uart::Console::poll_line` 返回的就是含终止符的整行。
fn handle_line(
    console: &mut Console<'static>,
    boot_select: &mut Option<esp_hal::peripherals::GPIO9<'static>>,
    line: &str,
    delay: &Delay,
) {
    match protocol::parse_uart_line(line) {
        // 空行忽略。
        protocol::UartCommand::Empty => {}

        protocol::UartCommand::Download => {
            if let Some(pin) = boot_select.take() {
                // GPIO9 输出低：构造即低电平，随后软件复位进入 ROM 下载模式。
                let mut boot = Output::new(pin, Level::Low, OutputConfig::default());
                boot.set_low();

                if console.write_bytes(protocol::UART_OK_DOWNLOAD.as_bytes()) {
                    // 等 UART FIFO 发完（25 字节 @115200 ≈ 2.2 ms）。
                    delay.delay_millis(20);
                    esp_hal::system::software_reset();
                }

                // 应答发送失败：报 ERR EXECUTION，不复位；GPIO9 保持低电平。
                let _ = console.write_bytes(protocol::UART_ERR_EXECUTION.as_bytes());
                core::mem::forget(boot);
            } else {
                // GPIO9 已被占用（重复请求）：执行失败。
                let _ = console.write_bytes(protocol::UART_ERR_EXECUTION.as_bytes());
            }
        }

        protocol::UartCommand::Invalid => {
            let _ = console.write_bytes(protocol::UART_ERR_COMMAND.as_bytes());
        }
    }
}

/// 往控制台写一行日志（没有控制台时静默丢弃）。
fn log(console: &mut Option<Console<'static>>, args: core::fmt::Arguments<'_>) {
    if let Some(console) = console.as_mut() {
        let _ = core::fmt::Write::write_fmt(console, args);
    }
}
