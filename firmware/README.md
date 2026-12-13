# ESP32-C3 温控器 Rust 固件工作区

本目录是 Rev I 温控器的正式固件，使用 **Rust**（[esp-hal] `no_std`）编译，目标 `riscv32imc-unknown-none-elf`（ESP32-C3）。不使用 ESP-IDF C 工程构建固件；分区表与 OTA 元数据沿用 ESP-IDF 兼容格式。

```text
firmware/
  Cargo.toml            工作区与共享依赖
  rust-toolchain.toml   固定 stable 工具链与 riscv32imc-unknown-none-elf 目标
  .cargo/config.toml    链接脚本、主机构建链接器与烧录 runner
  partitions.csv        4 MB Flash：NVS + OTA 元数据 + 双 1.875 MiB 应用槽 + storage 分区
  INTERFACES.md         固件内部接口与模块边界（冻结契约）
  thermal-core/         纯逻辑库：NTC 换算、曲线、配置、协议分帧、OTA 校验（可主机测试）
  thermal-controller/   ESP32-C3 二进制：驱动、任务、持久化、OTA 与无线接口
```

## 工具链

```powershell
rustup toolchain install stable      # 本项目要求 >= 1.100
rustup target add riscv32imc-unknown-none-elf
```

工作目录名含非 ASCII 字符时，Windows 上 WinLibs/MinGW 的 `ld.exe` 与 `dlltool.exe`
都无法处理产物路径（前者在链接 proc-macro 产物时报 `cannot find ...lib*.rlib`，后者在
生成 `windows-sys` 导入库时报 `Can't create .lib file: ... No such file or directory`）。
`.cargo/config.toml` 因此做了两件事：主机 GNU 目标改用 Rust 自带的 `rust-lld`；target 目录
设为 `../../../thermal-fw-target`。相对路径的基准是含 `.cargo` 的目录（即 `firmware/`），
所以本机实际落在 `C:\Users\77077\thermal-fw-target\`（可用 `cargo metadata --no-deps` 的
`target_directory` 核对）。若仓库位于纯 ASCII 路径下，可以删掉 `target-dir` 一行，产物会回到
`firmware/target/`。

## 主机测试

```powershell
cargo test -p thermal-core
```

覆盖 NTC 换算与故障边界、曲线插值与校验、配置读写与拒绝路径、BLE 分帧、UART 命令行、
OTA 镜像校验与令牌、输出分组与最小启动占空比、状态对象字段。

## 目标编译

```powershell
cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf
```

ELF：`C:\Users\77077\thermal-fw-target\riscv32imc-unknown-none-elf\release\thermal-controller`
（即 `.cargo/config.toml` 中 `target-dir` 下同名的目标目录）。

带无线（BLE 配置 / 状态 / OTA + 设备热点 HTTP / OTA）：

```powershell
cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf --features radio
```

`radio` 构建默认不编译详细 BLE 日志。需要诊断时额外启用 `ble-trace`：

```powershell
cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf --features radio,ble-trace
```

各构建产物路径相同，**后构建的会覆盖前一个**。供手机 OTA 使用的镜像须以 `--features radio`
构建，应用镜像上限为 1,966,080 字节。使用 `save-image` 时不要传 `--merge`；OTA 不接受整片 Flash 合并镜像。

## 生成可烧录镜像

```powershell
espflash save-image --chip esp32c3 --partition-table partitions.csv `
  C:\Users\77077\thermal-fw-target\riscv32imc-unknown-none-elf\release\thermal-controller `
  thermal-controller.bin
```

仅生成不含无线的镜像时，也可使用 `../scripts/build-firmware.ps1 -Image`。

## Flash 布局

| 区域 | 偏移 | 大小 |
| --- | ---: | ---: |
| bootloader | 0x00000 | — |
| 分区表 | 0x08000 | 0x1000 |
| nvs | 0x09000 | 24 KiB |
| otadata | 0x0F000 | 8 KiB |
| phy_init | 0x11000 | 4 KiB |
| ota_0 | 0x20000 | 1.875 MiB |
| ota_1 | 0x200000 | 1.875 MiB |
| storage | 0x3E0000 | 128 KiB |

`storage` 使用 `data/undefined`（子类型 `0x06`）而不是自定义子类型 `0x40`：esp-bootloader-esp-idf
在解析分区表时对未知 data 子类型会 panic，而 OTA 更新器会遍历整张表。

应用镜像上限 1,966,080 字节，与 `ota_0`/`ota_1` 槽容量一致。

`storage` 保存设备配置、BLE 配对信息与热点开关，使用双槽与 CRC。1.1.4 为热点开关使用独立双槽，
不改变原分区表或已有记录的布局。旧路由器凭据不读取、不删除；升级不等于擦除旧凭据。

## 烧录与恢复

下列命令用于需要整片擦除的首次烧录或分区表迁移。`erase-flash` 会清除配置、配对等所有记录；
沿用现有分区表的 OTA 升级不需要整片擦除。

```powershell
espflash erase-flash --chip esp32c3
espflash flash --chip esp32c3 --partition-table partitions.csv thermal-controller.bin
```

UART0（115200、8N1）接受 ASCII 行命令。`DOWNLOAD` 尝试拉低 GPIO9 并触发软件复位；
`OK DOWNLOAD GPIO9=LOW RESET` 仅为复位前应答，不证明已进入 ROM 下载模式。
须用连接 J5 RX/TX 的 3.3 V TTL 工具确认 ROM 握手后才可烧录；J5 VCC 保持空置。
语法或字符错误返回 `ERR COMMAND`，合法命令执行失败返回 `ERR EXECUTION`。

## 设备热点

- 热点启动时尝试将发射功率上限从驱动默认的 5 dBm 调到 11 dBm，采用 20 MHz 带宽；参数调用失败会保留可用热点并记诊断日志。实际信号与功耗需在 Rev I 板上测量。
- 1.1.4 无线固件仅运行设备热点，不运行 STA。旧 `a34f0002` 特征保留原 GATT 布局以兼容 Android 缓存，但拒绝写入；新版 App 不再提交路由器凭据。
- 配对后用 BLE `wifi.setEnabled` 保存布尔设定，成功落盘才返回 ACK。首次无有效记录默认关闭，重启恢复已保存的设定。`wifi.apActive` 表示热点实际运行，`wifi.error` 表示启动失败；关闭热点释放 `WifiController`，不影响 BLE 和本地温控。
- 每次启动热点随机生成 WPA2 8 位数字密码，SSID 加独立随机会话后缀，避免手机复用旧密码。凭据不落盘，仅经加密 BLE 状态提供。
- 手机加入热点后通过 DHCP 取址，设备为 `192.168.4.1`，仅服务单台手机，不提供外网。HTTP `/log`、`/status` 和 Wi-Fi OTA 仅在热点内可用。

## 设备重启

- 加密 BLE CONTROL 支持 `system.reboot`（立即重启）与 `reboot.schedule`（每天/每周定时重启）。立即重启先回写 ACK，再结束并保存运行记录、软复位。
- 设备没有 RTC，也不联网对时：定时重启由 App 用手机本地时间算出“距下一次重启的秒数”下发，固件把设置和倒计时保存在 `storage` 分区（与热点开关共用双槽记录，格式版本 2；旧的一字节热点记录仍可读）。到点后先落盘下一周期（每天 86400 秒 / 每周 604800 秒）再复位，因此连续运行期间按固定周期顺延；重新连接 App 时会重新校准。
- 定时重启到点若正在 OTA，顺延一分钟再检查，绝不中断升级。定时重启会先结束当前运行记录（落盘并关闭检查点），与手动 `system.reboot` 相同。
- `STATUS.reboot` 报告设置与 `nextInSeconds` 倒计时；旧固件没有该字段。

## OTA

Wi-Fi OTA 经加密 BLE 取得一次性令牌后，只通过设备热点向 `192.168.4.1` 的明文 HTTP `POST /api/v1/ota`
上传原始应用镜像。1.1.5 会把热点归属校验、上传、镜像校验和切槽阶段同时记录到 UART 与 `/log`。固件仍支持旧客户端通过已加密的 GATT 分帧传输。
两个通道共用一套 OTA 分区写入逻辑，同一时刻仅允许一个 OTA 会话。固件**边收边流式校验**
（`thermal_core::ota::ImageValidator`），写入非活动槽。1.875 MiB 的镜像无法在 SRAM 中整包缓冲；
只有校验通过才切槽并把新槽标记为 `New`，
失败路径一律放弃，不留可启动的半写入槽。令牌只在切槽成功后核销，失败的上传可在剩余有效期
（5 分钟）内直接重试。响应码约定见 `protocol/README.md`。

新固件启动后完成最小硬件初始化与配置读取（`thermal_core::boot::SelfCheck`）即确认有效；
自检失败则标记当前槽无效并切回另一槽。策略函数 `thermal_core::boot::decide` 由主机测试覆盖。
注意：自动回滚由固件自己执行，因为 espflash 烧录的预编译 bootloader 未开启
`CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`；若新镜像在跑到该自检之前就崩溃，则不会自动回滚。

## 功能边界

- 温控在本地运行，断网或 BLE 断开不影响；手机只做配置与监视。
- 探头短路、断线、ADC 失败或达到 `overTempC`（默认及上限 90 °C）时蜂鸣并请求风扇全速；水泵保持
  自身曲线与保护。
- 4 线/独立 PWM 走反相开漏语义：协议 `dutyPercent` 是接口第 4 脚的释放时间比例，LEDC 的
  GPIO 高电平比例取 `100 - dutyPercent`。`two_wire` / `three_wire` 没有控制脚，LEDC 通道改挂
  EN 脚（风扇 GPIO6、泵 GPIO5）做**非反相斩波**：`dutyPercent` 即导通占空比，0 = 断电、
  100 = 恒高。通道挂载在开机时按 `mode` 决定，改 `mode` 会触发重启。
- 测速用 GPIO 边沿中断计数（ESP32-C3 无 PCNT 外设），窗口 1000 ms，每脉冲只计一个边沿。
- 关闭 `radio` feature 时，仅保留本地温控与串口功能（定时重启设置仍从持久化记录读取，但没有 App 下发入口）。

## 待实机验证

- 旧固件升级后 Android 能否复用原 GATT 缓存、旧 `WIFI` 特征是否拒写，以及热点开关断电恢复、关闭后控制器释放是否符合预期。
- 手机能否连接新会话 SSID、通过 DHCP 取址并访问 HTTP；热点 Wi-Fi OTA 与 BLE OTA 均需验证整包上传、重启及版本回读。
- UART0 `DOWNLOAD` 后须验证实机 ROM 握手，不能只看软件 ACK。

主机测试和编译结果不能替代实机验证；这里不提供实测速率或功耗结论。

[esp-hal]: https://github.com/esp-rs/esp-hal
