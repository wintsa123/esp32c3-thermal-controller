# ESP32-C3 温控器 Rust 固件工作区

本目录是 Rev I 温控器的正式固件，使用 **Rust**（[esp-hal] `no_std`）编译，目标 `riscv32imc-unknown-none-elf`（ESP32-C3）。不使用 ESP-IDF C 工程构建固件；分区表与 OTA 元数据沿用 ESP-IDF 兼容格式。

```text
firmware/
  Cargo.toml            工作区与共享依赖
  rust-toolchain.toml   固定 stable 工具链与 riscv32imc-unknown-none-elf 目标
  .cargo/config.toml    链接脚本、主机构建链接器与烧录 runner
  partitions.csv        4 MB Flash：NVS + OTA 元数据 + 双 1.875 MiB 应用槽 + 配置分区
  INTERFACES.md         固件内部接口与模块边界（冻结契约）
  thermal-core/         纯逻辑库：NTC 换算、曲线、配置、协议分帧、OTA 校验（可主机测试）
  thermal-controller/   ESP32-C3 二进制：驱动、任务、持久化、OTA 与无线接口
```

## 工具链

```powershell
rustup toolchain install stable      # 需 >= 1.100（esp-hal 1.3 的 MSRV）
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

带无线（BLE 直传 OTA + Wi-Fi 热点 / STA OTA）：

```powershell
cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf --features radio
```

两种构建产物路径相同（`target/.../release/thermal-controller`），**后构建的会覆盖前一个**。
切换 feature 后请重新构建；需要同时保留两份时请自行复制。1.0.0 留档构建数据（不代表新版镜像大小）：

| 构建 | ELF（含 debug=2） | 镜像 `.bin` | 占 OTA 槽 | 镜像 SHA-256 |
| --- | ---: | ---: | ---: | --- |
| 默认（本地温控 + 串口） | 2,580,968 B | 139,696 B | 7.11% | `3dbe378bc32c4ee0faecabc6bd4ddbd0a2a17632b28989f3e5c957e7693aa259` |
| `--features radio` | 14,143,144 B | 849,952 B | 43.23% | `a1d2a9dd4cc8c6520899411e97536f69dffa7b7f9834c1f0e7c5614bf8033762` |

OTA 槽容量 1,966,080 B，两种镜像都在上限内。构建是确定性的（同一源码两次构建镜像哈希一致）；
构建产物 `.bin` 不纳入版本库。供 Android OTA 使用的 1.1.0 镜像须以 `--features radio` 构建，使用 `save-image` 时不要传 `--merge`。

## 生成可烧录镜像

```powershell
espflash save-image --chip esp32c3 --partition-table partitions.csv `
  C:\Users\77077\thermal-fw-target\riscv32imc-unknown-none-elf\release\thermal-controller `
  thermal-controller.bin
```

或使用脚本：`..\scripts\build-firmware.ps1 -Image`。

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

## 烧录与恢复

```powershell
espflash erase-flash --chip esp32c3
espflash flash --chip esp32c3 --partition-table partitions.csv thermal-controller.bin
```

UART0（115200 8N1）接受 ASCII 行命令：`DOWNLOAD` 会把 GPIO9 拉低后软件复位，使芯片进入
ROM 下载模式；应答 `OK DOWNLOAD GPIO9=LOW RESET`，之后由连接 J5 RX/TX 的 3.3 V TTL 工具
烧录，无需手动短接 BOOT。非法命令回 `ERR COMMAND`。

## OTA

Wi-Fi OTA 经加密 BLE 取得一次性令牌后，在路由器网络或 ESP 热点内向设备明文 HTTP `POST /api/v1/ota` 上传原始应用镜像；BLE OTA 通过已配对加密的 GATT 直接分帧传输，不需要 Wi-Fi 或令牌。两个通道共用一套 OTA 分区写入逻辑，同一时刻仅允许一个 OTA 会话。固件**边收边流式校验**（`thermal_core::ota::ImageValidator`，1.875 MiB
上限远大于 SRAM，无法整包缓冲），写入非活动槽；只有校验通过才切槽并把新槽标记为 `New`，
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
- 三路 PWM 为反相开漏语义：协议 `dutyPercent` 是接口第 4 脚的释放时间比例，LEDC 的 GPIO
  高电平比例取 `100 - dutyPercent`。`two_wire` 负载只用 GPIO5/GPIO6 启停。
- 配置与路由器凭据保存在 `storage` 分区（双槽 + CRC，A/B 轮换）；路由器凭据不进入状态或日志，但**明文存于 flash**，需要保密须启用 flash encryption。ESP 热点密码每次重新打开时随机生成，仅在内存中保存并经加密 BLE 状态读取。
- 测速用 GPIO 边沿中断计数（ESP32-C3 无 PCNT 外设），窗口 1000 ms，每脉冲只计一个边沿。
- 无线（`--features radio`）包含 BLE 配置/状态/OTA、路由器配网、ESP 热点和 HTTP OTA；关闭该 feature 时本地温控与串口功能不受影响。

[esp-hal]: https://github.com/esp-rs/esp-hal
