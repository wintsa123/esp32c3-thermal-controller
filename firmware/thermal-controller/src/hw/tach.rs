//! 三路测速：GPIO0 fan_a（J3.3）、GPIO1 pump（J2.3）、GPIO10 fan_b（J6.3）。
//!
//! # 为什么不是 PCNT（与 INTERFACES.md 第 1 节的实现载体差异）
//!
//! 契约第 3 节写的是"PCNT 三路测速"，但 **ESP32-C3 芯片没有 PCNT 外设**，两条独立证据：
//!
//! 1. `C:\esp\esp-idf-v6.0.2\components\soc\esp32c3\include\soc\soc_caps.h` 中没有
//!    `SOC_PCNT_SUPPORTED`（该文件只有 ADC/RMT/LEDC 等），而其他带 PCNT 的芯片都会定义它。
//! 2. esp-hal 的 `pcnt` 模块由 `#[cfg(pcnt_driver_supported)]` 控制，而 `pcnt_driver_supported`
//!    为真时 `for_each_pcnt_unit!` 必须在 `esp-metadata-generated` 的芯片元数据里生成单元表；
//!    实测 `_generated_esp32c3.rs` 在 0.5.3（esp-hal 1.2.x 用）与 0.7.0（1.3.x 用）**两个版本里
//!    都没有** `for_each_pcnt_unit!`（esp32/s2/s3/c5/c6/h2/h4/p4/s31 有，c2/c3 没有）。
//!
//! 因此改用 **GPIO 边沿中断计数**，语义与契约完全一致：
//! 1000 ms 窗口、每个脉冲只计一个边沿（`Event::FallingEdge`）、
//! `RPM = 60 × 计数 / (窗口秒数 × PPR)` 由 `thermal_core::control::rpm_from_count` 计算。
//!
//! 交接文档：三个测速脚都"经反相电平转换，MCU 侧有 3.3 V 上拉"。反相与否不影响边沿计数
//! （方波每周期只有一个下降沿），所以这里统一按下降沿计数。GPIO0/1/10 都是普通 GPIO，
//! 不在 strapping 脚之列。
//!
//! # 计数
//!
//! ISR 只做 `+1` 与清中断标志。计数用 `critical_section::Mutex<RefCell<..>>` 保护：
//! ESP32-C3 的 riscv32imc 没有 A 扩展，`core::sync::atomic` 的整数原子在目标上不可用，
//! 而 `portable-atomic` 在本工程里与 esp-hal 的 `unsafe-assume-single-core` 组合存在
//! feature 冲突（见汇报），所以不使用原子类型，改用临界区——临界区在单核 C3 上就是关中断，
//! 开销可忽略（测速脉冲最多几百赫兹）。
//!
//! 累计计数**从不回绕清零**，主循环用差分得到窗口计数，这样即使某个 tick 被推迟也不丢计数。

use core::cell::RefCell;

use critical_section::Mutex;
use esp_hal::gpio::{Event, Input, InputConfig, InputPin, Pull};

/// 三路测速，索引固定：0 = fan_a、1 = fan_b、2 = pump（与 `app::OUTPUT_ORDER` 一致）。
pub const TACH_COUNT: usize = 3;

/// 默认计数窗口（毫秒）。
pub const DEFAULT_WINDOW_MS: u32 = 1000;

/// ISR 与主循环共享的测速状态。
struct TachState {
    /// 累计脉冲数（从不清零）。
    counts: [u32; TACH_COUNT],
    /// 三个测速脚；中断处理程序需要 `&mut Input` 才能清标志。
    pins: [Option<Input<'static>>; TACH_COUNT],
}

static STATE: Mutex<RefCell<TachState>> = Mutex::new(RefCell::new(TachState {
    counts: [0; TACH_COUNT],
    pins: [None, None, None],
}));

/// 三个测速脚共用的 GPIO 中断处理程序。
///
/// 由 `main` 通过 `Io::set_interrupt_handler(tach_interrupt)` 安装（所有 GPIO 共用同一个
/// 中断入口，因此这里必须自己遍历三个脚）。
#[esp_hal::handler]
pub fn tach_interrupt() {
    critical_section::with(|cs| {
        let mut state = STATE.borrow_ref_mut(cs);
        for index in 0..TACH_COUNT {
            let Some(pin) = state.pins[index].as_mut() else {
                continue;
            };
            if pin.is_interrupt_set() {
                // 先清标志再计数：清完仍会继续边沿触发，不会丢脉冲。
                pin.clear_interrupt();
                state.counts[index] = state.counts[index].wrapping_add(1);
            }
        }
    });
}

/// 读取三个累计计数。
fn counts() -> [u32; TACH_COUNT] {
    critical_section::with(|cs| STATE.borrow_ref(cs).counts)
}

/// 测速计数器。
pub struct Tach {
    /// 计数窗口（毫秒）。
    window_ms: u32,
    /// 距上次出结果的累计时间。
    elapsed_ms: u32,
    /// 上次读取时的累计计数（用于差分）。
    last: Option<[u32; TACH_COUNT]>,
    /// 本次窗口实际跨度（毫秒），用于 RPM 换算。
    last_window_ms: u32,
}

impl Tach {
    /// 配置三个测速脚为带上拉的输入并使能下降沿中断。
    ///
    /// 调用前必须先 `Io::set_interrupt_handler(tach::tach_interrupt)`，
    /// 否则边沿触发会在没有处理程序时反复挂起中断。
    ///
    /// 参数顺序固定为 fan_a(GPIO0)、fan_b(GPIO10)、pump(GPIO1)。
    pub fn new<A, B, C>(fan_a: A, fan_b: B, pump: C) -> Self
    where
        A: InputPin + 'static,
        B: InputPin + 'static,
        C: InputPin + 'static,
    {
        // 三个引脚类型互不相同，只能分别安装（索引与 OUTPUT_ORDER 对齐）。
        install_input(0, fan_a);
        install_input(1, fan_b);
        install_input(2, pump);
        Self {
            window_ms: DEFAULT_WINDOW_MS,
            elapsed_ms: 0,
            last: None,
            last_window_ms: DEFAULT_WINDOW_MS,
        }
    }

    /// 每 tick 调用。累计到达窗口长度时返回本窗口的三路计数，否则返回 `None`。
    pub fn tick(&mut self, tick_ms: u32) -> Option<[u32; TACH_COUNT]> {
        // 初始化到第一次调度之间的计数没有对应的计时时间。
        let Some(last) = self.last.as_mut() else {
            self.last = Some(counts());
            return None;
        };
        self.elapsed_ms = self.elapsed_ms.saturating_add(tick_ms);
        if self.elapsed_ms < self.window_ms {
            return None;
        }

        self.last_window_ms = self.elapsed_ms;
        self.elapsed_ms = 0;

        let now = counts();
        let mut delta = [0u32; TACH_COUNT];
        for index in 0..TACH_COUNT {
            // 计数只增不减；wrapping 只是形式上的防御。
            delta[index] = now[index].wrapping_sub(last[index]);
            last[index] = now[index];
        }
        Some(delta)
    }

    /// 上一次出结果时使用的窗口长度（毫秒）。
    pub fn last_window_ms(&self) -> u32 {
        self.last_window_ms
    }
}

/// 把某个测速脚装进静态变量并开始监听下降沿。
fn install_input(index: usize, pin: impl InputPin + 'static) {
    if index >= TACH_COUNT {
        return;
    }
    // 板上已有 3.3 V 上拉，这里再加内部上拉只是防御（悬空时不会乱计数）。
    let mut input = Input::new(pin, InputConfig::default().with_pull(Pull::Up));
    input.listen(Event::FallingEdge);
    critical_section::with(|cs| {
        STATE.borrow_ref_mut(cs).pins[index] = Some(input);
    });
}
