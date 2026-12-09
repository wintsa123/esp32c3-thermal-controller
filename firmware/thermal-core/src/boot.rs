//! 首启确认 / 回滚策略与最小自检项（主机可测，供控制器 `ota.rs::on_boot` 调用）。
//!
//! 与 `protocol/README.md`「镜像写入 inactive OTA 分区并完成 ESP-IDF 镜像校验后切换
//! 启动分区。新固件启动时完成最小硬件初始化和配置读取后确认有效，否则执行回滚」一致。
//!
//! 状态取值对应 ESP-IDF 的 otadata 镜像状态；本模块只覆盖固件需要区分的取值，
//! 且只做纯决策：真正的 `esp_ota_mark_app_valid_cancel_rollback` /
//! `esp_ota_mark_app_invalid_rollback_and_reboot` 由控制器执行。

use heapless;

/// 与 ESP-IDF otadata 对应的镜像状态（只覆盖固件需要区分的取值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtaImageState {
    /// 刚写入、尚未被引导加载器选中（`ESP_OTA_IMG_NEW`）。
    New,
    /// 已被选中启动、但尚未确认（`ESP_OTA_IMG_PENDING_VERIFY`）。
    PendingVerify,
    /// 已确认有效（`ESP_OTA_IMG_VALID`）。
    Valid,
    /// 校验失败，需要回滚（`ESP_OTA_IMG_INVALID`）。
    Invalid,
    /// 没有 otadata 记录（`ESP_OTA_IMG_UNDEFINED`）。
    Undefined,
    /// 更新被中止（`ESP_OTA_IMG_ABORTED`）。
    Aborted,
}

/// 启动时的处理动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootAction {
    /// 首启确认：把当前镜像标记为有效，取消回滚。
    Confirm,
    /// 回滚到上一个可用镜像。
    Rollback,
    /// 无需动作（保持现状）。
    None,
}

/// 首启确认/回滚策略。
///
/// - `New` / `PendingVerify` + 自检通过 → [`BootAction::Confirm`]
/// - `New` / `PendingVerify` + 自检失败 → [`BootAction::Rollback`]
/// - 其余状态（`Valid` / `Invalid` / `Undefined` / `Aborted`）→ [`BootAction::None`]：
///   已确认的镜像不再确认，已回滚/无记录的状态也不再触发回滚，避免重启循环。
pub fn decide(state: OtaImageState, self_check_ok: bool) -> BootAction {
    match state {
        OtaImageState::New | OtaImageState::PendingVerify => {
            if self_check_ok {
                BootAction::Confirm
            } else {
                BootAction::Rollback
            }
        }
        OtaImageState::Valid
        | OtaImageState::Invalid
        | OtaImageState::Undefined
        | OtaImageState::Aborted => BootAction::None,
    }
}

/// 最小硬件自检项：全部为真才算通过。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SelfCheck {
    /// 时钟配置成功。
    pub clock_ok: bool,
    /// 上电先保持 GPIO5/GPIO6 为低、蜂鸣器关闭。
    pub power_rails_default_off: bool,
    /// 三路 PWM 初始化完成。
    pub pwm_ready: bool,
    /// NTC ADC 可用。
    pub adc_ready: bool,
    /// 配置已从 NVS 读出（或安全回落到默认值）。
    pub config_loaded: bool,
}

impl SelfCheck {
    /// 全部自检项通过。
    pub fn is_ok(&self) -> bool {
        self.clock_ok
            && self.power_rails_default_off
            && self.pwm_ready
            && self.adc_ready
            && self.config_loaded
    }

    /// 未通过项的名字，顺序固定为字段声明顺序：
    /// `clock_ok`、`power_rails_default_off`、`pwm_ready`、`adc_ready`、`config_loaded`。
    pub fn failed_steps(&self) -> heapless::Vec<&'static str, 5> {
        let mut steps = heapless::Vec::new();
        if !self.clock_ok {
            let _ = steps.push("clock_ok");
        }
        if !self.power_rails_default_off {
            let _ = steps.push("power_rails_default_off");
        }
        if !self.pwm_ready {
            let _ = steps.push("pwm_ready");
        }
        if !self.adc_ready {
            let _ = steps.push("adc_ready");
        }
        if !self.config_loaded {
            let _ = steps.push("config_loaded");
        }
        steps
    }
}
