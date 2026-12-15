//! ESP32-C3 温控器固件入口（Rust / esp-hal，`no_std`）。
//!
//! # 启动顺序（与 `firmware/INTERFACES.md` 第 3 节、Rev I 交接文档一致）
//!
//! 1. 时钟 + 堆（`esp_alloc`）；
//! 2. **安全默认**：GPIO5（PUMP_EN）、GPIO6/7（风扇 A/B）拉低，蜂鸣器关闭 —— 必须在任何 PWM
//!    初始化之前；
//! 3. UART0 控制台（115200 8N1，救援入口）；
//! 4. flash + 持久化记录 → 读配置（无记录则用协议默认）；
//! 5. LEDC 三路 PWM：频率与**通道挂载**都来自配置 —— `four_wire`/`independent_pwm` 挂第 4 脚
//!    控制脚（完成后释放），`two_wire`/`three_wire` 改挂 EN 脚做斩波（完成后 0% = 断电）；
//!    需要斩波的 EN 在这一步从 `Power` 移交给 LEDC；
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
mod records;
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
use thermal_core::{DeviceConfig, channel::ChannelPlan, config::OutputId, protocol};

use app::{RebootState, Shared};
use hw::{
    buzzer::Buzzer,
    ntc::Ntc,
    power::Power,
    pwm::{EnPins, Pwm},
    tach,
    uart::Console,
};

// ESP-IDF 应用描述符。espflash 生成镜像、以及 OTA 镜像描述都需要它；
// 版本号取 `CARGO_PKG_VERSION`（与 `thermal_core::FIRMWARE_VERSION` 一致，
// 下方 `const _` 断言保证不会漂移），项目名取 `CARGO_PKG_NAME`。
esp_bootloader_esp_idf::esp_app_desc!();

// no_std 二进制必须有 panic 处理程序。见下方 [`panic`]：先把三路负载断电，再复位。
//
// 注意**不能**用 `panic-halt`：`esp_hal::init()` 会关掉 SWD/RWDT/TIMG 全部看门狗
// （esp-hal 1.2.3 `lib.rs`），而 panic 时 GPIO 与 LEDC 会保持 panic 前的状态。
// 若 panic 发生在风扇/水泵运行中，停机意味着负载继续全速运转、温控循环停止、
// 超温保护失效，且没有任何复位兜底。

/// Rev M 将泵、风扇 A、风扇 B 分别接到 GPIO5、GPIO6、GPIO7。
const LOAD_EN_MASK: u32 = (1 << 5) | (1 << 6) | (1 << 7);

/// GPIO 寄存器（裸地址访问：panic 时不能依赖任何 HAL 状态）。
const GPIO_OUT_W1TC: *mut u32 = (0x6000_4000 + 0x0c) as *mut u32;
const GPIO_ENABLE_W1TS: *mut u32 = (0x6000_4000 + 0x24) as *mut u32;
/// `GPIO_FUNC0_OUT_SEL_CFG`：每脚 +4，GPIO5 → +0x14、GPIO6 → +0x18、GPIO7 → +0x1c。
const GPIO_FUNC_OUT_SEL_CFG: *mut u32 = (0x6000_4000 + 0x554) as *mut u32;
/// 把焊盘的输出信号选回 `GPIO_OUT_REG`（ESP32-C3 `SIG_GPIO_OUT_IDX` = 128）。
///
/// 2/3 线负载的 EN 由 LEDC 经 GPIO 矩阵斩波：此时焊盘跟随 LEDC 波形，
/// 只写 `GPIO_OUT_W1TC` 改不了 EN 电平，必须先把输出选择改回 GPIO，
/// 才能像 4 线模式那样"panic 即断电"（`oen_sel=0`：输出使能仍由 `GPIO_ENABLE` 决定）。
const SIG_GPIO_OUT_IDX: u32 = 128;

/// UART0：FIFO 写口与状态寄存器（`txfifo_cnt` 在 bit 16..24）。
const UART0_FIFO: *mut u32 = 0x6000_0000 as *mut u32;
const UART0_STATUS: *const u32 = (0x6000_0000 + 0x1c) as *const u32;

/// panic 处理：**先断电，再报错，最后复位**。
///
/// 1. 用裸寄存器把 GPIO5/GPIO6/GPIO7 拉低并强制输出——三路负载立即断电，
///    不依赖已经可能不一致的 HAL 状态；panic 若发生在初始化之前，这三脚本就是输入，
///    强制拉低同样安全。斩波中的 EN 由 LEDC 驱动，所以先把输出选择改回 GPIO
///    （`SIG_GPIO_OUT_IDX`），否则拉低 `GPIO_OUT` 不会改变 EN 电平。
/// 2. 轮询 UART0 TX FIFO 把 panic 信息打出去（有界自旋，写不出去也不卡死）。
/// 3. `software_reset()`：重新走安全默认初始化。因为 esp-hal 关闭了所有看门狗，
///    这里必须自己复位，否则设备会带着"负载断电但永不恢复"的状态停住。
#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    unsafe {
        core::ptr::write_volatile(GPIO_FUNC_OUT_SEL_CFG.add(5), SIG_GPIO_OUT_IDX);
        core::ptr::write_volatile(GPIO_FUNC_OUT_SEL_CFG.add(6), SIG_GPIO_OUT_IDX);
        core::ptr::write_volatile(GPIO_FUNC_OUT_SEL_CFG.add(7), SIG_GPIO_OUT_IDX);
        core::ptr::write_volatile(GPIO_OUT_W1TC, LOAD_EN_MASK);
        core::ptr::write_volatile(GPIO_ENABLE_W1TS, LOAD_EN_MASK);
    }

    let mut text = heapless::String::<192>::new();
    let _ = core::fmt::write(
        &mut text,
        format_args!("PANIC: {info}\r\n负载已断电（GPIO5/6/7 拉低），即将复位\r\n"),
    );
    unsafe {
        for byte in text.as_bytes() {
            let mut spins = 0u32;
            while (core::ptr::read_volatile(UART0_STATUS) >> 16) & 0xff >= 128 {
                spins += 1;
                if spins > 200_000 {
                    break;
                }
            }
            core::ptr::write_volatile(UART0_FIFO, u32::from(*byte));
        }
    }

    esp_hal::system::software_reset()
}

/// 温控周期（毫秒）。
const TICK_MS: u64 = 250;
/// 主循环空转间隔（毫秒）。取小值以保证 UART 行命令与 DOWNLOAD 响应及时。
const IDLE_MS: u32 = 2;
/// 堆大小。配置 JSON ≤ 4 KiB、状态 ≤ 1 KiB、OTA 扇区缓冲 4 KiB，64 KiB 余量充足。
const HEAP_SIZE: usize = 64 * 1024;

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

/// 运行记录推进方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordAction {
    /// 普通一步：按风扇工作状态开始/结束记录并落盘采样。
    Step,
    /// 复位/关机类事件：结束当前记录（落盘 + 关闭检查点）。
    Finish,
}

/// 运行记录错误 → 日志短文本。
fn records_error_text(error: thermal_core::records::RecordError) -> &'static str {
    records::error_text(error)
}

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
    /// 设备级设置（热点开关 + 定时重启）。
    settings: RefCell<store::DeviceSettings>,
    /// 下一次定时重启的单调时钟毫秒数（`None` = 未启用或已触发）。
    reboot_deadline_ms: RefCell<Option<u64>>,
    /// 已请求重启、等待 BLE ACK 发完的复位时刻。
    reboot_at_ms: RefCell<Option<u64>>,
    /// 是否已经为当前设置打印过“定时重启已启用”日志。
    reboot_armed_logged: core::cell::Cell<bool>,
    /// 运行记录（时间序列）：页缓冲 + 8 槽环形落盘状态。
    records: RefCell<records::RecordStore>,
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
        let mut power = Power::new(peripherals.GPIO5, peripherals.GPIO6, peripherals.GPIO7);
        let mut buzzer = Buzzer::new(peripherals.GPIO2);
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
        // 上电安全默认的证据：三路 EN 均为低（0）。
        log(
            &mut console,
            format_args!(
                "Rev M safe: PUMP_EN={} FA_EN={} FB_EN={}\r\n",
                u8::from(power.pump_on()),
                u8::from(power.fan_on(0)), u8::from(power.fan_on(1))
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

        // 设备级设置：热点开关 + 定时重启。旧固件只有一字节热点记录，定时重启视为关闭。
        let settings = storage
            .as_ref()
            .map(|storage| storage.load_settings(&mut flash))
            .unwrap_or_default();

        // ---- 4. PWM：频率与通道挂载都来自配置，完成后各口释放 / 各 EN 断电 ----
        let frequencies = [
            app::frequency_of(&config, OutputId::FanA),
            app::frequency_of(&config, OutputId::FanB),
            app::frequency_of(&config, OutputId::Pump),
        ];
        // 通道挂载按 `mode` 在开机时决定（`thermal_core::channel`）：2/3 线负载的 EN 交给 LEDC
        // 斩波，其余 EN 仍由 `Power` 直接驱动。移交前 `Power::new` 已把三路 EN 驱动为低，
        // 且 `into_peripheral_output` 冻结焊盘配置，因此即使 LEDC 初始化失败，三路 EN 仍是低电平。
        let plan = ChannelPlan::for_config(&config);
        let en = EnPins {
            fan_a: if plan.chopped(0) { power.take_fan_en(0) } else { None },
            fan_b: if plan.chopped(1) { power.take_fan_en(1) } else { None },
            pump: if plan.pump_en_chopped() {
                power.take_pump_en()
            } else {
                None
            },
        };
        log(
            &mut console,
            format_args!(
                "power: FA_EN={} FB_EN={} PUMP_EN={}（direct=GPIO 直接驱动，chopped=由 LEDC 斩波）\r\n",
                if power.fan_direct(0) { "direct" } else { "chopped" },
                if power.fan_direct(1) { "direct" } else { "chopped" },
                if power.pump_direct() { "direct" } else { "chopped" },
            ),
        );
        let pwm = match Pwm::new(
            peripherals.LEDC,
            peripherals.GPIO4,
            peripherals.GPIO18,
            peripherals.GPIO19,
            plan,
            en,
            frequencies,
        ) {
            Ok(pwm) => {
                log(
                    &mut console,
                    format_args!(
                        "pwm: fan_a={}Hz fan_b={}Hz pump={}Hz；挂载 fan_a={} fan_b={} pump={}（release=第 4 脚控制脚，fan_en/pump_en=EN 斩波）\r\n",
                        frequencies[0],
                        frequencies[1],
                        frequencies[2],
                        plan.route(0).map_or("-", |route| route.as_str()),
                        plan.route(1).map_or("-", |route| route.as_str()),
                        plan.route(2).map_or("-", |route| route.as_str()),
                    ),
                );
                Some(pwm)
            }
            Err(_) => {
                // 频率超出 LEDC 可表示范围（配置校验应已拦住）或 LEDC 初始化失败：
                // 保持所有负载断电（移交的 EN 焊盘仍是低电平），并在主循环里报警。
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
            ota::BootOutcome::RolledBack => {
                log(
                    &mut console,
                    format_args!("ota: 自检失败，已切回上一槽；正在复位\r\n"),
                );
                Delay::new().delay_millis(20);
                esp_hal::system::software_reset();
            }
            ota::BootOutcome::NotPending => {}
            ota::BootOutcome::Unknown => log(
                &mut console,
                format_args!("ota: 无有效 otadata 条目（首次上电属正常）\r\n"),
            ),
        }

        // ---- 8. 共享状态 ----
        let mut shared = Shared::new(config);
        shared.reboot = RebootState {
            enabled: settings.reboot.enabled,
            mode: settings.reboot.mode,
            weekday: settings.reboot.weekday,
            hour: settings.reboot.hour,
            minute: settings.reboot.minute,
            next_in_seconds: settings
                .reboot
                .enabled
                .then_some(settings.reboot.delay_secs),
        };
        shared.hardware_fault = pwm.is_none();
        #[cfg(feature = "radio")]
        if let Some(storage) = storage.as_ref() {
            // 热点**上电一律关闭**：只有用户在 App 里显式打开才会开启，且空闲 10 分钟自动关闭
            // （见 `radio::wifi::HOTSPOT_IDLE_TIMEOUT`）。
            //
            // 这里刻意**不**恢复持久化的开关值：设备重启/断电恢复后不该自己把热点带起来
            // （旧固件曾把开关持久化为 true，导致刚烧完固件热点就是开的）。
            // `wifi.setEnabled` 仍会写入持久化槽位，仅用于记录用户最后一次的选择。
            let _last_choice = storage.load_hotspot_enabled(&mut flash);
            shared.wifi_provisioning.set_enabled(false);
        }

        // ---- 9. 运行记录：扫描 8 个槽位，页缓冲 4 KiB 放堆上（控制环起来后才建记录）----
        let records = records::RecordStore::new(storage.as_ref(), &mut flash);

        Self {
            shared: RefCell::new(shared),
            flash: RefCell::new(flash),
            storage,
            settings: RefCell::new(settings),
            reboot_deadline_ms: RefCell::new(None),
            reboot_at_ms: RefCell::new(None),
            reboot_armed_logged: core::cell::Cell::new(false),
            records: RefCell::new(records),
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

    /// 往控制台写一行日志（没有控制台时静默丢弃），同时存入日志环形缓冲。
    ///
    /// 环形缓冲让日志不再依赖 UART：`GET /log`（Wi-Fi）可以取回最近 N 行，
    /// 即使当时没有人接着串口。串口输出的部分只影响可见性，不影响记录。
    fn log(&self, args: core::fmt::Arguments<'_>) {
        if let Some(console) = self.console.borrow_mut().as_mut() {
            let _ = core::fmt::Write::write_fmt(console, args);
        }
        #[cfg(feature = "radio")]
        crate::radio::diag::push_printed(args);
    }

    /// 主循环的一步：先应用 BLE 待办，再轮询 UART 与温控 tick，最后推进运行记录。
    ///
    /// **不含任何 `await`**，因此内部所有 `RefCell` 借用都不会跨越挂起点。
    fn step(&self, start: Instant, last_tick_ms: &mut u64) {
        let now_ms = start.elapsed().as_millis();

        #[cfg(feature = "radio")]
        self.drain_mailbox(now_ms);
        self.service_reboot(now_ms);

        // UART 行命令（非阻塞，保留 CR/LF 一起交给 thermal-core 判定）。
        // 先解析再处理：`DOWNLOAD` 会在应答后立刻软复位，必须先结束运行记录。
        let line = match self.console.borrow_mut().as_mut() {
            Some(console) => console.poll_line(),
            None => None,
        };
        if let Some(line) = line {
            let command = protocol::parse_uart_line(&line);
            if matches!(command, protocol::UartCommand::Download) {
                self.pump_records(now_ms, RecordAction::Finish);
            }
            let mut console = self.console.borrow_mut();
            if let Some(console) = console.as_mut() {
                let mut boot_select = self.boot_select.borrow_mut();
                handle_line(console, &mut boot_select, command, &self.delay);
            }
        }

        // 无线任务直接写入日志环形缓冲的事件：这里补打到串口。
        // 只取"还没打印过"的行，且不经 `log()`（避免在环形里重复记录）。
        #[cfg(feature = "radio")]
        while let Some(line) = crate::radio::diag::pop_for_uart() {
            if let Some(console) = self.console.borrow_mut().as_mut() {
                let _ = core::fmt::Write::write_fmt(console, format_args!("{}\r\n", line));
            }
        }

        // 本地温控 tick
        if now_ms.saturating_sub(*last_tick_ms) >= TICK_MS
            || self.shared.borrow().temporary_update_due(now_ms)
        {
            // 传给 tick 的是**未截断**的真实间隔：测速窗口必须与实际计数的脉冲区间一致，
            // 否则卡顿一次（例如一次 flash 扇区擦写）就会让 RPM 按 1 s 窗口换算而虚高数倍。
            let elapsed = now_ms.saturating_sub(*last_tick_ms);
            *last_tick_ms = now_ms;
            let elapsed_ms = elapsed.min(u64::from(u32::MAX)) as u32;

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
            app::tick(&mut self.shared.borrow_mut(), &mut io, elapsed_ms, now_ms);
            drop(io);

            // 上板诊断：每 8 个 tick（2 秒）打印一次采样电压、温度与故障，
            // 便于在没有示波器/万用表的情况下排查探头与分压网络。
            {
                let shared = self.shared.borrow();
                if shared.tick_index % 8 == 0 {
                    let faults = shared.faults;
                    let outputs = &shared.outputs;
                    match (shared.last_volts, shared.temperature_c) {
                        (Some(volts), Some(temp)) => self.log(format_args!(
                            "dbg: V={:.3}V T={:.1}C short={} open={} adc={} over={} duty={:.0}/{:.0}/{:.0}\r\n",
                            volts,
                            temp,
                            faults.ntc_short as u8,
                            faults.ntc_open as u8,
                            faults.adc_error as u8,
                            faults.over_temperature as u8,
                            outputs[0].duty_percent,
                            outputs[1].duty_percent,
                            outputs[2].duty_percent
                        )),
                        (Some(volts), None) => self.log(format_args!(
                            "dbg: V={:.3}V T=-- short={} open={} adc={} over={}\r\n",
                            volts,
                            faults.ntc_short as u8,
                            faults.ntc_open as u8,
                            faults.adc_error as u8,
                            faults.over_temperature as u8
                        )),
                        (None, _) => self.log(format_args!("dbg: ADC 读取失败\r\n")),
                    }
                }
            }

            let can_restart = {
                let shared = self.shared.borrow();
                #[cfg(feature = "radio")]
                let ready = !shared.ota_busy();
                #[cfg(not(feature = "radio"))]
                let ready = true;
                ready && shared.should_restart()
            };
            if can_restart {
                self.log(format_args!("config: PWM 频率已变更，软件复位使其生效\r\n"));
                // 复位前结束运行记录（落盘 + 关闭检查点）。
                self.pump_records(now_ms, RecordAction::Finish);
                self.delay.delay_millis(20);
                esp_hal::system::software_reset();
            }
        }

        // 运行记录：按风扇工作状态开/停记录，把 tick 里取到的采样交给记录模块。
        self.pump_records(now_ms, RecordAction::Step);
    }

    /// 运行记录状态推进：风扇工作段开始/结束、3 s 采样落盘、OTA/复位请求。
    ///
    /// - [`RecordAction::Step`]：按 `Shared::fan_working` 的上升/下降沿开始/结束记录，
    ///   把 tick 取到的采样交给记录模块，并处理 OTA 的「尽快落盘」请求；
    /// - [`RecordAction::Finish`]：复位/关机类事件前结束当前记录（落盘 + 关闭检查点）。
    ///
    /// 全程同步，不跨越 `await` 持有任何 `RefCell` 借用。
    fn pump_records(&self, now_ms: u64, action: RecordAction) {
        let Some(storage) = self.storage.as_ref() else {
            return;
        };
        let (fan_working, pending, flush_requested, finish_requested, hold) = {
            let mut shared = self.shared.borrow_mut();
            (
                shared.fan_working,
                shared.record_pending.take(),
                core::mem::take(&mut shared.record_flush_requested),
                core::mem::take(&mut shared.record_finish_requested),
                shared.record_hold,
            )
        };
        let mut records = self.records.borrow_mut();
        let mut flash = self.flash.borrow_mut();

        // 复位/关机类事件：结束记录后不再采样。
        if matches!(action, RecordAction::Finish) || finish_requested {
            if finish_requested {
                // 即将复位（蓝牙自愈复位有 100 ms 窗口）：在真正复位前禁止再开新记录。
                self.shared.borrow_mut().record_hold = true;
            }
            if records.is_recording() {
                if let Err(error) = records.finish(storage, &mut flash, now_ms) {
                    self.log(format_args!(
                        "record: 结束记录失败（{}）\r\n",
                        records_error_text(error)
                    ));
                }
            }
            return;
        }

        // 已请求结束记录、等待复位：不再开始新记录。
        if hold {
            return;
        }

        if fan_working {
            // 风扇开始工作：立刻开一条新记录（身份头 + 清空槽位）。
            if !records.is_recording() {
                let uptime_sec = (now_ms / 1000).min(u64::from(u32::MAX)) as u32;
                if let Err(error) = records.begin(storage, &mut flash, uptime_sec, now_ms) {
                    self.log(format_args!(
                        "record: 开始记录失败（{}）\r\n",
                        records_error_text(error)
                    ));
                    return;
                }
            }
            if let Some(sample) = pending {
                if let Err(error) = records.push_sample(storage, &mut flash, sample, now_ms) {
                    self.log(format_args!(
                        "record: 采样落盘失败（{}）\r\n",
                        records_error_text(error)
                    ));
                }
            }
            // OTA 开始：把当前缓冲尽快落盘（记录继续）。
            if flush_requested {
                if let Err(error) = records.flush(storage, &mut flash, now_ms) {
                    self.log(format_args!(
                        "record: 落盘失败（{}）\r\n",
                        records_error_text(error)
                    ));
                }
            }
        } else if records.is_recording() {
            // 两个风扇都不再工作：结束这条记录。
            if let Err(error) = records.finish(storage, &mut flash, now_ms) {
                self.log(format_args!(
                    "record: 结束记录失败（{}）\r\n",
                    records_error_text(error)
                ));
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

    /// 无线：把 BLE 投递的配置/凭据落地并应用。
    ///
    /// CONFIG 校验在 BLE 侧同步完成，这里应用并持久化。
    #[cfg(feature = "radio")]
    fn drain_mailbox(&self, now_ms: u64) {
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

        // 立即重启：BLE 侧已先发出 ACK；留 300 ms 让写响应离开协议栈再复位。
        if pending.reboot_now {
            self.log(format_args!("reboot: 收到立即重启请求\r\n"));
            *self.reboot_at_ms.borrow_mut() = Some(now_ms.saturating_add(300));
        }

        // 定时重启设置：BLE 侧已持久化，这里更新内存并重新校准倒计时。
        if let Some(schedule) = pending.reboot_schedule {
            let delay_ms = u64::from(schedule.delay_seconds) * 1000;
            *self.reboot_deadline_ms.borrow_mut() = schedule
                .enabled
                .then_some(now_ms.saturating_add(delay_ms));
            self.reboot_armed_logged.set(false);
            {
                let mut settings = self.settings.borrow_mut();
                settings.reboot = store::RebootSettings {
                    enabled: schedule.enabled,
                    mode: if matches!(schedule.mode, thermal_core::protocol::RebootMode::Weekly) {
                        1
                    } else {
                        0
                    },
                    weekday: schedule.weekday,
                    hour: schedule.hour,
                    minute: schedule.minute,
                    delay_secs: schedule.delay_seconds,
                };
            }
            let mut shared = self.shared.borrow_mut();
            shared.reboot.enabled = schedule.enabled;
            shared.reboot.mode = if matches!(schedule.mode, thermal_core::protocol::RebootMode::Weekly) { 1 } else { 0 };
            shared.reboot.weekday = schedule.weekday;
            shared.reboot.hour = schedule.hour;
            shared.reboot.minute = schedule.minute;
            shared.reboot.next_in_seconds = schedule.enabled.then_some(schedule.delay_seconds);
            drop(shared);
            self.log(format_args!(
                "reboot: 定时重启设置已更新（{}）\r\n",
                if schedule.enabled { "启用" } else { "关闭" }
            ));
        }
    }

    /// 保存设备级设置（失败只记日志，不 panic）。
    fn persist_settings(&self) {
        let settings = *self.settings.borrow();
        if let Some(storage) = self.storage.as_ref() {
            let mut flash = self.flash.borrow_mut();
            if storage.save_settings(&mut flash, &settings).is_err() {
                self.log(format_args!("settings: 保存失败\r\n"));
            }
        }
    }

    /// 维护定时重启倒计时；到点后结束运行记录并软复位。
    ///
    /// 设备没有 RTC/联网对时：倒计时由 App 用手机时间算好并下发，周期重启后固件按
    /// 「每天/每周」的固定秒数顺延，因此连续运行期间不需要手机在线。
    fn service_reboot(&self, now_ms: u64) {
        // 立即重启与到点重启共用复位窗口：先结束运行记录再复位。
        let at = *self.reboot_at_ms.borrow();
        if let Some(at) = at {
            if now_ms >= at {
                self.log(format_args!("reboot: 结束运行记录并复位\r\n"));
                self.pump_records(now_ms, RecordAction::Finish);
                self.delay.delay_millis(20);
                esp_hal::system::software_reset();
            }
        }

        let mut deadline = *self.reboot_deadline_ms.borrow();
        let settings = *self.settings.borrow();
        if deadline.is_none() && settings.reboot.enabled {
            let interval = if settings.reboot.mode == 1 { 604_800u32 } else { 86_400u32 };
            // 首次上电若没有有效倒计时（旧记录/异常写入），按一个完整周期起算，避免开机即重启。
            let delay_secs = if settings.reboot.delay_secs > 0 {
                settings.reboot.delay_secs
            } else {
                interval
            };
            deadline = Some(now_ms.saturating_add(u64::from(delay_secs) * 1000));
            if !self.reboot_armed_logged.replace(true) {
                self.log(format_args!(
                    "reboot: 定时重启已启用，{} 秒后执行\r\n",
                    delay_secs
                ));
            }
        }
        if let Some(at) = deadline {
            if now_ms >= at {
                let busy = {
                    let shared = self.shared.borrow();
                    shared.ota_busy() || shared.temporary_busy()
                };
                if busy {
                    // 固件升级/刷写或临时风扇控制期间不得复位；顺延一分钟后再检查。
                    deadline = Some(now_ms.saturating_add(60_000));
                    self.log(format_args!("reboot: 升级或临时控制中，定时重启顺延\r\n"));
                } else {
                    // 先落盘下一周期，再进入复位窗口：重启后按周期继续，无需手机对时。
                    let interval = if settings.reboot.mode == 1 { 604_800u32 } else { 86_400u32 };
                    {
                        let mut current = self.settings.borrow_mut();
                        current.reboot.delay_secs = interval;
                    }
                    self.persist_settings();
                    self.shared.borrow_mut().reboot.next_in_seconds = Some(interval);
                    self.log(format_args!("reboot: 定时重启触发\r\n"));
                    deadline = None;
                    *self.reboot_at_ms.borrow_mut() = Some(now_ms.saturating_add(200));
                }
            }
        }
        *self.reboot_deadline_ms.borrow_mut() = deadline;
        let next = deadline.map(|at| {
            let remaining = at.saturating_sub(now_ms);
            ((remaining + 999) / 1000).min(u64::from(u32::MAX)) as u32
        });
        let current = self.shared.borrow().reboot.next_in_seconds;
        if current != next {
            self.shared.borrow_mut().reboot.next_in_seconds = next;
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

    #[cfg(feature = "radio")]
    async fn control_loop_async(&self) -> ! {
        let start = Instant::now();
        let mut last_tick_ms: u64 = 0;
        loop {
            self.step(start, &mut last_tick_ms);
            let rebooting = self
                .shared
                .borrow()
                .ota_reboot_at
                .is_some_and(|at| at <= embassy_time::Instant::now());
            if rebooting {
                // OTA 成功后复位前结束运行记录（落盘 + 关闭检查点）。
                self.pump_records(start.elapsed().as_millis(), RecordAction::Finish);
                esp_hal::system::software_reset();
            }
            // 让出执行器：无线分支在两次轮询之间运行。
            embassy_time::Timer::after_millis(IDLE_MS as u64).await;
        }
    }

    /// 无线：并发驱动温控循环、BLE、STA/AP 网络栈、OTA 服务与热点 DHCP。
    #[cfg(feature = "radio")]
    async fn run_async(&self) -> ! {
        use alloc::boxed::Box;

        use radio::{
            ble,
            http::{OtaServer, HTTP_PORT},
            wifi, BleBridge, OtaBridge, RecordBridge, TokenBridge, WifiBridge,
        };

        // 大对象放堆上：trouble-host 的 HostResources 与网络栈资源都不适合放任务栈。
        let ap_resources: &'static mut embassy_net::StackResources<{ radio::NET_SOCKETS }> =
            Box::leak(Box::new(embassy_net::StackResources::new()));
        let ble_resources: &'static mut ble::Resources = Box::leak(Box::new(ble::Resources::new()));

        // ---- ESP 热点网络栈（关闭时不初始化 Wi-Fi 控制器） ----
        let Some(wifi_peripheral) = self.wifi_peripheral.borrow_mut().take() else {
            self.log(format_args!("wifi: WIFI 外设已被取用\r\n"));
            self.control_loop_async().await
        };
        let seed = esp_hal::rng::Rng::new().random() as u64;
        let (ap, mut ap_runner, ap_mac) = wifi::stack(ap_resources, seed);

        // ---- BLE GATT peripheral ----
        let Some(bt_peripheral) = self.bt_peripheral.borrow_mut().take() else {
            self.log(format_args!("ble: BT 外设已被取用\r\n"));
            self.control_loop_async().await
        };
        let connector = match esp_radio::ble::controller::BleConnector::new(
            bt_peripheral,
            Default::default(),
        ) {
            Ok(connector) => connector,
            Err(_) => {
                self.log(format_args!("ble: 控制器初始化失败\r\n"));
                self.control_loop_async().await
            }
        };
        // trouble-host 要求先包 `ExternalController`。
        let radio_controller = ble::Radio::new(connector);

        // 设备唯一 OTA 上传令牌（BLE 签发、HTTP 核销）。
        let token = RefCell::new(thermal_core::ota::UploadToken::new());

        // 适配器借用共享单元，所有动态借用均不会跨越 await。
        let mut ble_bridge = BleBridge::new(
            &self.shared,
            &self.mailbox,
            &token,
            self.storage.as_ref(),
            &self.flash,
        );
        let mut wifi_bridge = WifiBridge::new(&self.shared);
        let mut ap_token = TokenBridge::new(&token);
        let mut ap_ota = OtaBridge::new(&self.shared, &self.flash, &self.mailbox);
        let mut ble_ota = OtaBridge::new(&self.shared, &self.flash, &self.mailbox);
        // 运行记录只读接口：列表来自 RAM 元数据，数据从 flash 槽位分块读取。
        let mut record_bridge = RecordBridge::new(
            &self.shared,
            &self.records,
            self.storage.as_ref(),
            &self.flash,
        );

        self.log(format_args!(
            "radio: 已启动（每 {} ms 轮询本地温控）\r\n",
            IDLE_MS
        ));

        embassy_futures::join::join5(
            // 本地温控与无线状态无关。
            self.control_loop_async(),
            // 热点网络栈为手机分配本地地址。
            embassy_futures::join::join(ap_runner.run(), wifi::serve_dhcp(ap)),
            // BLE GATT peripheral（加密 + bonding）。
            ble::run(
                &mut ble_bridge,
                &mut ble_ota,
                ble::BondStore::new(self.storage.as_ref(), &self.flash),
                radio_controller,
                ble_resources,
            ),
            async {
                OtaServer::new(&mut ap_token, &mut ap_ota, &mut record_bridge)
                    .serve(ap, HTTP_PORT)
                    .await
            },
            wifi::run(wifi_peripheral, ap, ap_mac, &mut wifi_bridge),
        )
        .await;

        loop {
            embassy_time::Timer::after_millis(1000).await;
        }
    }
}

/// 处理一条 UART 命令。
///
/// `thermal_core::protocol::parse_uart_line` 要求把行终止符一起传入（`"DOWNLOAD\r\n"` 等），
/// `hw::uart::Console::poll_line` 返回的就是含终止符的整行；解析放在 `step` 里完成，
/// 以便 `DOWNLOAD` 在应答前先把运行记录落盘。
fn handle_line(
    console: &mut Console<'static>,
    boot_select: &mut Option<GPIO9<'static>>,
    command: protocol::UartCommand,
    delay: &Delay,
) {
    match command {
        // 空行忽略。
        protocol::UartCommand::Empty => {}

        protocol::UartCommand::Download => {
            if let Some(pin) = boot_select.take() {
                // GPIO9 输出低：构造即低电平。
                let mut boot = Output::new(pin, Level::Low, OutputConfig::default());
                boot.set_low();

                if console.write_bytes(protocol::UART_OK_DOWNLOAD.as_bytes()) {
                    // 等 UART FIFO 发完（25 字节 @115200 ≈ 2.2 ms）。
                    delay.delay_millis(20);
                    esp_hal::system::software_reset();
                }

                // 应答发送失败：报 ERR EXECUTION，不复位。
                //
                // **不能** `mem::forget(boot)`：那会把 GPIO9 永久钉在低电平输出，
                // 之后任何复位（OTA、配置变更、看门狗、手动）都可能被 ROM 判为下载模式，
                // 设备停在 ROM 里不跑温控，且必须断电才能恢复。这里让 `boot` 正常析构，
                // 引脚回到高阻，由板上上拉恢复为普通启动。
                let _ = console.write_bytes(protocol::UART_ERR_EXECUTION.as_bytes());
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

/// 往控制台写一行启动期日志（没有控制台时静默丢弃），同时存入日志环形缓冲。
///
/// 启动横幅（`thermal-controller <版本> 启动`、`safe:`、`pwm:` 等）必须进环形，
/// 否则 Wi-Fi `GET /log` 里看不到启动信息。
fn log(console: &mut Option<Console<'static>>, args: core::fmt::Arguments<'_>) {
    if let Some(console) = console.as_mut() {
        let _ = core::fmt::Write::write_fmt(console, args);
    }
    #[cfg(feature = "radio")]
    crate::radio::diag::push_printed(args);
}
