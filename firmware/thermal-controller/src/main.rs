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
//!
//! # 无无线构建
//!
//! `#[esp_hal::main] fn main` → [`App::new`] → [`App::control_loop_blocking`]，
//! 行为与引入无线之前一致（阻塞式超级循环 + `Delay`）。
//!
//! # 无线构建（`feature = "radio"`）
//!
//! esp-radio **要求先启动 esp-rtos 调度器**，而 embassy-executor 0.10 不再提供
//! `block_on`，因此无线构建把整个应用放进 esp-rtos 的 embassy 执行器：
//!
//! ```text
//! #[esp_hal::main] fn main
//!   └─ esp_rtos::embassy::Executor::run(|spawner| spawner.spawn(radio_app(peripherals)))
//!        └─ App::new()          // esp_rtos::start(...) + 既有初始化顺序，一字不改
//!        └─ App::run_async()    // join5：温控循环 / 网络栈 / BLE / OTA HTTP / Wi-Fi STA
//! ```
//!
//! 温控循环是 `join5` 的一个分支，空转时 `await` 一次 `Timer`（代替原先的 `delay 2 ms`），
//! 因此两次轮询之间 BLE/HTTP/Wi-Fi 都能运行；`INTERFACES.md` 第 0 节
//! 「无线不得阻塞本地温控」由 `join` 的协作式调度保证。
//!
//! 为让「无线（异步）」与「无无线（阻塞）」两条入口共用同一份实现，`App` 的硬件句柄
//! 都放在 `RefCell` 里（`step` 内不会有 `await`，借用不会跨越挂起点）。
//! 无线所需的大对象（`StackResources`、trouble-host 的 `HostResources`）放堆上，
//! 避免主任务栈被顶爆。

#![no_std]
#![no_main]

extern crate alloc;

mod app;
mod hw;
mod ota;
mod store;

#[cfg(feature = "radio")]
mod radio;

use core::cell::RefCell;

use esp_bootloader_esp_idf::partitions::FlashStorage;
use esp_hal::{
    delay::Delay,
    gpio::{Io, Level, Output, OutputConfig},
    peripherals::{GPIO9, Peripherals},
    time::Instant,
};
// `#[ram(reclaimed)]` 属性由 esp-hal 导出（无线构建的堆取自 bootloader 回收区）。
#[cfg(feature = "radio")]
use esp_hal::ram;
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

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

/// 无无线构建：阻塞式超级循环。
#[cfg(not(feature = "radio"))]
#[esp_hal::main]
fn main() -> ! {
    esp_alloc::heap_allocator!(size: HEAP_SIZE);

    let app = App::new(esp_hal::init(esp_hal::Config::default()));
    app.control_loop_blocking()
}

/// 无线构建：整个应用跑在 esp-rtos 的 embassy 执行器上。
#[cfg(feature = "radio")]
#[esp_hal::main]
fn main() -> ! {
    esp_alloc::heap_allocator!(size: HEAP_SIZE);
    // esp-radio 的 blob 会大量 malloc：再从 bootloader 回收区补一块堆。
    esp_alloc::heap_allocator!(#[ram(reclaimed)] size: radio::RADIO_HEAP_SIZE);

    let peripherals = esp_hal::init(esp_hal::Config::default());

    let mut executor = esp_rtos::embassy::Executor::new();
    // SAFETY: `executor` 是本函数的局部量，`run` 永不返回，因此提升为 `'static` 是安全的
    // （esp-hal 的 `#[esp_rtos::main]` 宏对 async main 做同样的处理）。
    let executor: &'static mut esp_rtos::embassy::Executor =
        unsafe { &mut *core::ptr::addr_of_mut!(executor) };

    executor.run(|spawner| {
        // 任务池耗尽不应发生（`Resources` 已按需放大）；构造失败时执行器进入空闲。
        if let Ok(task) = radio_app(peripherals) {
            let _ = spawner.spawn(task);
        }
    });
}

/// 无线构建的应用任务：`App::new` 里先 `esp_rtos::start(...)`，再并发驱动各子系统。
#[cfg(feature = "radio")]
#[embassy_executor::task]
async fn radio_app(peripherals: Peripherals) {
    let app = App::new(peripherals);
    app.run_async().await;
}

// ---------------------------------------------------------------------------
// 应用状态
// ---------------------------------------------------------------------------

/// 初始化完成后主循环需要持有的全部状态。
///
/// 引入无线之前这些量都是 `main` 的局部变量；为了让「无线（异步）」与「无无线（阻塞）」
/// 两条入口共用同一份实现，这里收拢成一个结构体，硬件初始化顺序与数值一字未改。
/// 需要改写的硬件句柄放在 `RefCell` 里，使得无线分支可以用 `&App` 与温控分支共享。
struct App<'d> {
    shared: RefCell<Shared>,
    // 无无线构建只读配置、不写 flash，因此这两个字段在那里不被读取。
    #[allow(dead_code)]
    flash: RefCell<FlashStorage<'d>>,
    #[allow(dead_code)]
    storage: Option<store::Storage>,
    /// BLE → 主循环的待办（仅无线构建）。
    #[cfg(feature = "radio")]
    mailbox: RefCell<radio::Mailbox>,
    /// Wi-Fi / BLE 外设（仅无线构建；由 `run_async` 取出一次）。
    #[cfg(feature = "radio")]
    wifi_peripheral: RefCell<Option<esp_hal::peripherals::WIFI<'static>>>,
    #[cfg(feature = "radio")]
    bt_peripheral: RefCell<Option<esp_hal::peripherals::BT<'static>>>,
    power: RefCell<Power<'static>>,
    pwm: RefCell<Option<Pwm>>,
    buzzer: RefCell<Buzzer<'static>>,
    ntc: RefCell<Ntc<'static>>,
    tach: RefCell<tach::Tach>,
    console: RefCell<Option<Console<'static>>>,
    /// GPIO9 只在收到 DOWNLOAD 命令时才驱动（BOOT strapping 脚，平时保持高阻）。
    boot_select: RefCell<Option<GPIO9<'static>>>,
    delay: Delay,
}

impl<'d> App<'d> {
    /// 既有的启动顺序：安全默认 → UART → flash/配置 → PWM → 测速 → NTC → OTA 确认。
    fn new(peripherals: Peripherals) -> Self {
        // ---- 无线：先启动 esp-rtos 调度器（esp-radio 的硬性要求）----
        // 必须在任何 `WifiController::new` / `BleConnector::new` 之前完成。
        #[cfg(feature = "radio")]
        {
            let timg0 = esp_hal::timer::timg::TimerGroup::new(peripherals.TIMG0);
            esp_rtos::start(timg0.timer0, peripherals.FROM_CPU_INTR0);
        }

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
                log(
                    &mut console,
                    format_args!("store: 找不到 storage 分区，使用默认配置\r\n"),
                );
                None
            }
        };

        let config = match storage.as_ref().and_then(|s| s.load_config(&mut flash)) {
            Some(config) => {
                log(&mut console, format_args!("config: 已加载\r\n"));
                config
            }
            None => {
                log(&mut console, format_args!("config: 使用默认值\r\n"));
                DeviceConfig::defaults()
            }
        };

        // ---- 4. PWM：频率来自配置，完成后各口释放 ----
        let frequencies = [
            app::frequency_of(&config, OutputId::FanA),
            app::frequency_of(&config, OutputId::FanB),
            app::frequency_of(&config, OutputId::Pump),
        ];
        let pwm = match Pwm::new(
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
                // 频率超出 LEDC 可表示范围（配置校验应已拦住）或 LEDC 初始化失败：
                // 保持所有负载断电，并在主循环里报警。
                log(&mut console, format_args!("pwm: 初始化失败，负载保持断电\r\n"));
                None
            }
        };

        // ---- 5. 测速：GPIO 边沿中断（ESP32-C3 无 PCNT，见 hw::tach 顶部注释）----
        let mut io_mux = Io::new(peripherals.IO_MUX);
        io_mux.set_interrupt_handler(tach::tach_interrupt);
        // 顺序固定 fan_a(GPIO0)、fan_b(GPIO10)、pump(GPIO1)，与 app::OUTPUT_ORDER 对齐。
        let tach = tach::Tach::new(peripherals.GPIO0, peripherals.GPIO10, peripherals.GPIO1);

        // ---- 6. NTC ----
        let ntc = Ntc::new(peripherals.ADC1, peripherals.GPIO3, config.ntc_supply_mv);

        // ---- 7. OTA 首启确认 / 回滚 ----
        // 自检内容：时钟与堆已就绪、EN/蜂鸣器安全默认已生效、配置已读取、PWM 已按配置初始化。
        // 其中只有 PWM 初始化可能失败（其余步骤没有失败路径或失败后仍可运行）。
        let self_check_ok = pwm.is_some();
        match ota::on_boot(&mut flash, self_check_ok) {
            ota::BootOutcome::Confirmed => {
                log(&mut console, format_args!("ota: 新镜像自检通过，已确认有效\r\n"))
            }
            ota::BootOutcome::RolledBack => log(
                &mut console,
                format_args!("ota: 自检失败，已标记无效并回滚到上一槽\r\n"),
            ),
            ota::BootOutcome::NotPending => {}
            ota::BootOutcome::Unknown => log(
                &mut console,
                format_args!("ota: 无有效 otadata 条目（首次上电属正常）\r\n"),
            ),
        }

        // ---- 8. 共享状态 ----
        let mut shared = Shared::new(config);
        shared.hardware_fault = pwm.is_none();

        Self {
            shared: RefCell::new(shared),
            flash: RefCell::new(flash),
            storage,
            #[cfg(feature = "radio")]
            mailbox: RefCell::new(radio::Mailbox::new()),
            #[cfg(feature = "radio")]
            wifi_peripheral: RefCell::new(Some(peripherals.WIFI)),
            #[cfg(feature = "radio")]
            bt_peripheral: RefCell::new(Some(peripherals.BT)),
            power: RefCell::new(power),
            pwm: RefCell::new(pwm),
            buzzer: RefCell::new(buzzer),
            ntc: RefCell::new(ntc),
            tach: RefCell::new(tach),
            console: RefCell::new(console),
            boot_select: RefCell::new(Some(peripherals.GPIO9)),
            delay: Delay::new(),
        }
    }

    /// 往控制台写一行日志（没有控制台时静默丢弃）。
    fn log(&self, args: core::fmt::Arguments<'_>) {
        if let Some(console) = self.console.borrow_mut().as_mut() {
            let _ = core::fmt::Write::write_fmt(console, args);
        }
    }

    /// 主循环的一步：先把 BLE 投递的待办应用/持久化，再轮询 UART 与温控 tick。
    ///
    /// **不含任何 `await`**，因此内部所有 `RefCell` 借用都不会跨越挂起点。
    fn step(&self, start: Instant, last_tick_ms: &mut u64) {
        #[cfg(feature = "radio")]
        self.drain_mailbox();

        // UART 行命令（非阻塞，保留 CR/LF 一起交给 thermal-core 判定）
        if let Some(console) = self.console.borrow_mut().as_mut() {
            if let Some(line) = console.poll_line() {
                let mut boot_select = self.boot_select.borrow_mut();
                handle_line(console, &mut boot_select, &line, &self.delay);
            }
        }

        // 本地温控 tick
        let now_ms = start.elapsed().as_millis();
        if now_ms.saturating_sub(*last_tick_ms) >= TICK_MS {
            let elapsed = now_ms.saturating_sub(*last_tick_ms).min(MAX_TICK_MS as u64) as u32;
            *last_tick_ms = now_ms;

            let mut power = self.power.borrow_mut();
            let mut pwm = self.pwm.borrow_mut();
            let mut buzzer = self.buzzer.borrow_mut();
            let mut ntc = self.ntc.borrow_mut();
            let mut tach = self.tach.borrow_mut();
            let mut io = app::Io {
                power: &mut power,
                pwm: &mut pwm,
                buzzer: &mut buzzer,
                ntc: &mut ntc,
                tach: &mut tach,
            };
            app::tick(&mut self.shared.borrow_mut(), &mut io, elapsed);
            drop(io);

            if self.shared.borrow().should_restart() {
                self.log(format_args!(
                    "config: PWM 频率已变更，软件复位使其生效\r\n"
                ));
                self.delay.delay_millis(20);
                esp_hal::system::software_reset();
            }
        }
    }

    /// 无无线：阻塞式主循环，与引入无线之前的行为一致。
    #[cfg(not(feature = "radio"))]
    fn control_loop_blocking(&self) -> ! {
        let start = Instant::now();
        let mut last_tick_ms: u64 = 0;
        loop {
            self.step(start, &mut last_tick_ms);
            self.delay.delay_millis(IDLE_MS);
        }
    }

    /// 无线：把 BLE 投递的配置/凭据落到持久化层并应用。
    ///
    /// 校验已经在 BLE 侧同步完成（`DeviceConfig::from_json` / `parse_wifi_credentials`），
    /// 这里只做「应用 + 持久化」，因此每次至多一次 flash 写，不阻塞温控。
    #[cfg(feature = "radio")]
    fn drain_mailbox(&self) {
        let pending = radio::take_pending(&self.mailbox);

        // rename 等已就地生效的改动：只补一次持久化。
        if pending.persist_config {
            let config = self.shared.borrow().config.clone();
            self.persist_config(&config);
        }

        if let Some(config) = pending.config {
            // `Shared::apply_config` 需要 `Option<&Pwm>`；PWM 归温控循环所有，只能在这里应用。
            let pwm = self.pwm.borrow();
            self.shared
                .borrow_mut()
                .apply_config(config.clone(), pwm.as_ref());
            drop(pwm);
            self.persist_config(&config);
        }

        if let Some(json) = pending.wifi_json {
            if let Some(storage) = self.storage.as_ref() {
                let mut flash = self.flash.borrow_mut();
                match storage.save_wifi(&mut flash, json.as_bytes()) {
                    Ok(()) => self.log(format_args!("wifi: 凭据已保存\r\n")),
                    // 凭据内容不得回显，只报失败。
                    Err(_) => self.log(format_args!("wifi: 凭据保存失败\r\n")),
                }
            }
        }
    }

    /// 持久化一份配置（日志里不含任何凭据）。
    #[cfg(feature = "radio")]
    fn persist_config(&self, config: &DeviceConfig) {
        if let Some(storage) = self.storage.as_ref() {
            let mut flash = self.flash.borrow_mut();
            match storage.save_config(&mut flash, config) {
                Ok(()) => self.log(format_args!("config: 已保存\r\n")),
                Err(_) => self.log(format_args!("config: 保存失败\r\n")),
            }
        }
    }

    /// 无线：并发驱动温控循环、网络栈、BLE、OTA HTTP 服务与 Wi-Fi STA。
    ///
    /// 五个分支都不会结束，因此本函数永不返回。
    #[cfg(feature = "radio")]
    async fn run_async(&self) -> ! {
        use alloc::boxed::Box;

        use radio::{
            ble,
            http::{HTTP_PORT, OtaServer},
            wifi::Sta,
            BleBridge, OtaBridge, TokenBridge, WifiBridge,
        };

        // 大对象放堆上：trouble-host 的 HostResources 与网络栈资源都不适合放任务栈。
        let net_resources: &'static mut embassy_net::StackResources<{ radio::NET_SOCKETS }> =
            Box::leak(Box::new(embassy_net::StackResources::new()));
        let ble_resources: &'static mut ble::Resources = Box::leak(Box::new(ble::Resources::new()));

        // ---- Wi-Fi STA ----
        let Some(wifi_peripheral) = self.wifi_peripheral.borrow_mut().take() else {
            self.log(format_args!("wifi: WIFI 外设已被取用\r\n"));
            loop {
                embassy_time::Timer::after_millis(1000).await;
            }
        };
        let seed = esp_hal::rng::Rng::new().random() as u64;
        let (mut sta, mut net_runner) = match Sta::runner(wifi_peripheral, net_resources, seed) {
            Ok(pair) => pair,
            Err(_) => {
                self.log(format_args!("wifi: 控制器初始化失败\r\n"));
                loop {
                    embassy_time::Timer::after_millis(1000).await;
                }
            }
        };
        // `Stack` 是 Copy：必须在 `sta.run()` 独占 `sta` 之前取出。
        let stack = sta.stack();

        // ---- BLE GATT peripheral ----
        let Some(bt_peripheral) = self.bt_peripheral.borrow_mut().take() else {
            self.log(format_args!("ble: BT 外设已被取用\r\n"));
            loop {
                embassy_time::Timer::after_millis(1000).await;
            }
        };
        let connector =
            match esp_radio::ble::controller::BleConnector::new(bt_peripheral, Default::default()) {
                Ok(connector) => connector,
                Err(_) => {
                    self.log(format_args!("ble: 控制器初始化失败\r\n"));
                    loop {
                        embassy_time::Timer::after_millis(1000).await;
                    }
                }
            };
        // trouble-host 要求先包 `ExternalController`。
        let radio_controller = ble::Radio::new(connector);

        // 设备唯一 OTA 上传令牌（BLE 签发、HTTP 核销）。
        let token = RefCell::new(thermal_core::ota::UploadToken::new());

        // 四个薄适配器：各自只借用不可变的共享单元，因此可以同时存在于同一个 `join`。
        let mut ble_bridge = BleBridge::new(&self.shared, &self.mailbox, &token);
        let mut wifi_bridge = WifiBridge::new(&self.shared, &self.mailbox);
        let mut token_bridge = TokenBridge::new(&token);
        let mut ota_bridge = OtaBridge::new(&self.shared, &self.flash);

        // 上电先把已保存的凭据交给 Wi-Fi 任务（未配网则等待 BLE 写入）。
        if let Some(storage) = self.storage.as_ref() {
            let stored = {
                let mut flash = self.flash.borrow_mut();
                storage.load_wifi(&mut flash)
            };
            if let Some(json) = stored {
                if let Ok(parsed) = thermal_core::protocol::parse_wifi_credentials(&json) {
                    self.mailbox.borrow_mut().wifi_credentials =
                        Some(radio::wifi::WifiCredentials {
                            ssid: parsed.ssid,
                            password: parsed.password,
                        });
                }
            }
        }
        self.log(format_args!(
            "radio: 已启动（每 {} ms 轮询本地温控）\r\n",
            IDLE_MS
        ));

        embassy_futures::join::join5(
            // 本地温控主循环（唯一实现，见 `step`）。
            async {
                let start = Instant::now();
                let mut last_tick_ms: u64 = 0;
                loop {
                    self.step(start, &mut last_tick_ms);
                    // 让出执行器：无线分支在两次轮询之间运行。
                    embassy_time::Timer::after_millis(IDLE_MS as u64).await;
                }
            },
            // DHCP 网络栈驱动。
            async { net_runner.run().await },
            // BLE GATT peripheral（加密 + bonding）。
            ble::run(&mut ble_bridge, radio_controller, ble_resources),
            // 局域网 OTA 上传（明文 HTTP，仅 STA 地址）。
            async {
                OtaServer::new(&mut token_bridge, &mut ota_bridge)
                    .serve(stack, HTTP_PORT)
                    .await
            },
            // STA 连接与 IPv4 上报。
            sta.run(&mut wifi_bridge),
        )
        .await;

        loop {
            embassy_time::Timer::after_millis(1000).await;
        }
    }
}

/// 处理一行 UART 命令。
///
/// `thermal_core::protocol::parse_uart_line` 要求把行终止符一起传入（`"DOWNLOAD\r\n"` 等），
/// `hw::uart::Console::poll_line` 返回的就是含终止符的整行。
fn handle_line(
    console: &mut Console<'static>,
    boot_select: &mut Option<GPIO9<'static>>,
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
