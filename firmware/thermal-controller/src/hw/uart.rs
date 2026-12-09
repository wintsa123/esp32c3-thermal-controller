//! UART0 行命令（救援入口）：115200 8N1，GPIO20 RX / GPIO21 TX（J5）。
//!
//! 合法命令只有 `DOWNLOAD`（大小写敏感、不忽略空白，判定在 `thermal_core::protocol`）：
//!
//! - `DOWNLOAD` → GPIO9 输出低 → 回 `OK DOWNLOAD GPIO9=LOW RESET\r\n` → 软件复位。
//! - 语法/字符错误 → `ERR COMMAND\r\n`。
//! - 合法但执行失败 → `ERR EXECUTION\r\n`。
//! - 空行（`\r`、`\n`、`\r\n`）→ 忽略。
//!
//! **行终止符要一起交给 `parse_uart_line`**（契约要求 `"DOWNLOAD\r\n"` 这种带终止符的形式），
//! 所以这里返回的是含 CR/LF 的整行。
//!
//! 读取是非阻塞的：先看 `read_ready()` 再读 1 字节（`Uart::read` 在 FIFO 空时会阻塞，
//! 不能直接调用）。每次 `poll_line` 最多返回一行，未读完的字节留在硬件 FIFO 里。

use esp_hal::{
    gpio::interconnect::{PeripheralInput, PeripheralOutput},
    uart::{Config as UartConfig, Uart},
};

/// 行缓冲容量（含 CR/LF）。行命令很短，40 足够；超长行会被截断，
/// 截断后的内容必然不等于 `DOWNLOAD`，因此自然落入 `ERR COMMAND`。
pub const LINE_CAPACITY: usize = 40;

/// UART0 控制台。
pub struct Console<'d> {
    uart: Uart<'d, esp_hal::Blocking>,
    line: heapless::String<LINE_CAPACITY>,
    /// 上一拍看到 CR，等待可能的 LF（CRLF）。
    saw_cr: bool,
    /// CR 单独结束一行时，把紧随其后的字节推迟到下一轮。
    deferred: Option<u8>,
}

impl<'d> Console<'d> {
    /// 初始化 UART0（115200 8N1）。失败时不 panic，由调用方决定（本固件仍继续跑温控）。
    pub fn new(
        uart: impl esp_hal::uart::Instance + 'd,
        rx: impl PeripheralInput<'d>,
        tx: impl PeripheralOutput<'d>,
    ) -> Result<Self, esp_hal::uart::ConfigError> {
        // Config::default() 即 115200 8N1。
        let uart = Uart::new(uart, UartConfig::default())?
            .with_rx(rx)
            .with_tx(tx);
        Ok(Self {
            uart,
            line: heapless::String::new(),
            saw_cr: false,
            deferred: None,
        })
    }

    /// 非阻塞取一行（含行终止符）。没有完整行时返回 `None`。
    pub fn poll_line(&mut self) -> Option<heapless::String<LINE_CAPACITY>> {
        loop {
            if let Some(byte) = self.deferred.take() {
                if let Some(line) = self.feed(byte) {
                    return Some(line);
                }
                continue;
            }

            if !self.uart.read_ready() {
                return None;
            }

            let mut byte = [0u8; 1];
            match self.uart.read(&mut byte) {
                Ok(1) => {}
                // 读不到（硬件错误或空读）就结束本轮，不 panic。
                _ => return None,
            }

            if let Some(line) = self.feed(byte[0]) {
                return Some(line);
            }
        }
    }

    /// 发送原始字节。返回是否全部写入并刷出。
    pub fn write_bytes(&mut self, bytes: &[u8]) -> bool {
        if self.uart.write(bytes).is_err() {
            return false;
        }
        self.uart.flush().is_ok()
    }

    /// 按行状态机吃一个字节；返回完整行时表示本行结束。
    fn feed(&mut self, byte: u8) -> Option<heapless::String<LINE_CAPACITY>> {
        if self.saw_cr {
            self.saw_cr = false;
            if byte == b'\n' {
                self.push(byte);
                return Some(self.finish());
            }
            // 单独的 CR 结束一行；本字节属于下一行，推迟处理。
            self.deferred = Some(byte);
            return Some(self.finish());
        }

        if byte == b'\r' {
            self.saw_cr = true;
            self.push(byte);
            return None;
        }
        if byte == b'\n' {
            self.push(byte);
            return Some(self.finish());
        }

        self.push(byte);
        None
    }

    /// 追加一个字节。超长时丢弃该字节（结果行必然不是合法命令）。
    fn push(&mut self, byte: u8) {
        let _ = self.line.push(byte as char);
    }

    /// 取走当前行缓冲。
    fn finish(&mut self) -> heapless::String<LINE_CAPACITY> {
        core::mem::take(&mut self.line)
    }
}

/// 便于用 `write!` 输出启动日志。
impl core::fmt::Write for Console<'_> {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        if self.write_bytes(text.as_bytes()) {
            Ok(())
        } else {
            Err(core::fmt::Error)
        }
    }
}
