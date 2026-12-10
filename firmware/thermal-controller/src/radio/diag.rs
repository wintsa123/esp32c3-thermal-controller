//! 运行日志环形缓冲：主循环与无线任务都写这里，串口与 Wi-Fi `GET /log` 各取所需。
//!
//! 设计要点：
//!
//! - **环形保存最近 N 行**（不因串口输出而丢弃），因此 `GET /log` 能拿到完整近况，
//!   即使当时没人看串口。
//! - 每行带自增序号：串口输出只打印"还没打印过"的行（[`pop_for_uart`]），
//!   与环形的历史快照（[`snapshot_into`]）互不干扰，也不会重复。
//! - 临界区里只做入队/取序号，格式化在临界区外完成，避免长时间关中断。
//! - 队列满时覆盖最旧的一行：诊断场景下最新事件最重要。

use core::cell::RefCell;

use critical_section::Mutex;
use heapless::String;

/// 单条消息长度上限（不含调用方加的前缀）。
pub const LINE_CAP: usize = 96;
/// 环形容量（行数）。
const RING_CAP: usize = 64;

/// 一行日志。
#[derive(Clone)]
struct Entry {
    /// 全局自增序号，用于区分"是否已打印过"。
    seq: u32,
    line: String<LINE_CAP>,
}

struct Ring {
    entries: [Option<Entry>; RING_CAP],
    /// 下一个待分配序号。
    next_seq: u32,
    /// 已写入的行数（用于按时间顺序遍历）。
    written: u32,
    /// 串口已经打印到的序号。
    uart_seq: u32,
}

static RING: Mutex<RefCell<Ring>> = Mutex::new(RefCell::new(Ring {
    entries: [const { None }; RING_CAP],
    next_seq: 0,
    written: 0,
    uart_seq: 0,
}));

/// 推入一行日志（**尚未打印到 UART**，由 [`pop_for_uart`] 补打）。
///
/// 供无线任务等"没有控制台"的代码使用。
pub fn push(args: core::fmt::Arguments<'_>) {
    push_inner(args, false);
}

/// 推入一行日志（**已经打印到 UART**，不再补打）。
///
/// 供 `App::log` / 启动期日志使用：它们自己写串口，若再走 [`pop_for_uart`]
/// 会在串口上出现两次（而且第二次会被冠以 `ble: ` 前缀）。
pub fn push_printed(args: core::fmt::Arguments<'_>) {
    push_inner(args, true);
}

fn push_inner(args: core::fmt::Arguments<'_>, printed: bool) {
    let mut line = String::<LINE_CAP>::new();
    if core::fmt::Write::write_fmt(&mut line, args).is_err() && line.is_empty() {
        // 什么都没写进去（理论上不会发生）：丢弃。
        return;
    }
    // 注意：`write_fmt` 溢出时返回 Err，但已写入的前缀保留在 `line` 里，
    // 所以超长日志是**截断**而不是整行丢弃——诊断信息通常在前面。
    critical_section::with(|cs| {
        let mut ring = RING.borrow(cs).borrow_mut();
        let seq = ring.next_seq;
        ring.next_seq = ring.next_seq.wrapping_add(1);
        let slot = (ring.written as usize) % RING_CAP;
        ring.entries[slot] = Some(Entry { seq, line });
        ring.written = ring.written.wrapping_add(1);
        if printed {
            // 已经打印过：把串口游标推到本行之后。
            let next = seq.wrapping_add(1);
            if next.wrapping_sub(ring.uart_seq) < RING_CAP as u32 {
                ring.uart_seq = next;
            }
        }
    });
}

/// 取出一行"串口还没打印过"的日志，供主循环写 UART。
pub fn pop_for_uart() -> Option<String<LINE_CAP>> {
    critical_section::with(|cs| {
        let mut ring = RING.borrow(cs).borrow_mut();
        let oldest = ring.written.saturating_sub(RING_CAP as u32);
        if ring.uart_seq < oldest {
            // 串口落后太多：跳过已被覆盖的行，只保证不重复打印。
            ring.uart_seq = oldest;
        }
        if ring.uart_seq >= ring.written {
            return None;
        }
        let seq = ring.uart_seq;
        ring.uart_seq = seq.wrapping_add(1);
        let slot = (seq as usize) % RING_CAP;
        ring.entries[slot].as_ref().map(|entry| entry.line.clone())
    })
}

/// 把最近日志**按时间顺序**追加到 `out`，最多 `max_bytes` 字节（含换行）。
///
/// **保留最新的行**：容量不够时从最旧的开始丢，而不是丢掉最新的诊断信息。
/// 全过程不占大栈帧（不复制整环），也不在临界区里分配内存：
/// `out` 的容量在进入临界区前预留好，临界区内只做 `push_str`。
///
/// 返回实际写入的行数。
pub fn snapshot_into(out: &mut alloc::string::String, max_bytes: usize) -> usize {
    // 先预留，确保临界区内的 push_str 不会触发堆分配。
    out.reserve(max_bytes);

    critical_section::with(|cs| {
        let ring = RING.borrow(cs).borrow_mut();
        let oldest = ring.written.saturating_sub(RING_CAP as u32);

        // 第一趟：从最新往回累计，找出仍在预算内的起点。
        let mut start = ring.written;
        let mut budget = 0usize;
        let mut seq = ring.written;
        while seq > oldest {
            seq -= 1;
            let slot = (seq as usize) % RING_CAP;
            let Some(entry) = ring.entries[slot].as_ref() else {
                continue;
            };
            if entry.seq != seq {
                continue;
            }
            let cost = entry.line.len() + 2;
            if budget + cost > max_bytes {
                break;
            }
            budget += cost;
            start = seq;
        }

        // 第二趟：从起点按时间顺序写出。
        let mut written = 0usize;
        for seq in start..ring.written {
            let slot = (seq as usize) % RING_CAP;
            let Some(entry) = ring.entries[slot].as_ref() else {
                continue;
            };
            if entry.seq != seq {
                continue;
            }
            out.push_str(entry.line.as_str());
            out.push_str("\r\n");
            written += 1;
        }
        written
    })
}
