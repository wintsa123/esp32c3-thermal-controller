//! 硬件驱动模块。
//!
//! 只做 IO 与寄存器配置，所有可测逻辑都在 `thermal-core`。
//! 初始化顺序由 `main` 保证：先 GPIO5/GPIO6 拉低、蜂鸣器关闭，再配置 PWM。

pub mod buzzer;
pub mod ntc;
pub mod power;
pub mod pwm;
pub mod tach;
pub mod uart;
