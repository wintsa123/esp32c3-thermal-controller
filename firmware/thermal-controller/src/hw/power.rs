//! Rev M 每个 EN 单独持有，开启斩波时只移交该口的引脚。
use esp_hal::gpio::{Level, Output, OutputConfig, OutputPin};

pub struct Power<'d> {
    pump_en: Option<Output<'d>>,
    fans: [Option<Output<'d>>; 2],
}

impl<'d> Power<'d> {
    pub fn new(pump: impl OutputPin + 'd, a: impl OutputPin + 'd, b: impl OutputPin + 'd) -> Self {
        Self {
            pump_en: Some(Output::new(pump, Level::Low, OutputConfig::default())),
            fans: [
                Some(Output::new(a, Level::Low, OutputConfig::default())),
                Some(Output::new(b, Level::Low, OutputConfig::default())),
            ],
        }
    }

    pub fn take_pump_en(&mut self) -> Option<Output<'d>> { self.pump_en.take() }

    pub fn take_fan_en(&mut self, index: usize) -> Option<Output<'d>> {
        self.fans[index].take()
    }

    pub fn all_off(&mut self) {
        self.set_pump(false);
        self.set_fans([false; 2]);
    }

    pub fn set_pump(&mut self, on: bool) { set_level(self.pump_en.as_mut(), on); }

    pub fn set_fans(&mut self, on: [bool; 2]) {
        for (pin, enabled) in self.fans.iter_mut().zip(on) {
            set_level(pin.as_mut(), enabled);
        }
    }

    pub fn pump_direct(&self) -> bool { self.pump_en.is_some() }
    pub fn fan_direct(&self, index: usize) -> bool { self.fans[index].is_some() }
    pub fn pump_on(&self) -> bool { self.pump_en.as_ref().is_some_and(|p| p.is_set_high()) }
    pub fn fan_on(&self, index: usize) -> bool { self.fans[index].as_ref().is_some_and(|p| p.is_set_high()) }
}

fn set_level(pin: Option<&mut Output<'_>>, on: bool) {
    if let Some(pin) = pin {
        if on { pin.set_high(); } else { pin.set_low(); }
    }
}
