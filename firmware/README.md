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

带无线（BLE + Wi-Fi + 局域网 OTA）：

```powershell
cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf --features radio
```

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

手机经加密 BLE 授权取得一次性令牌后，在同一局域网内向设备明文 HTTP `POST /api/v1/ota`
上传原始应用镜像。固件写入非活动槽并校验镜像，随后切换启动槽；新固件启动后完成最小初始化
与配置读取即确认有效，未确认则由引导程序回滚到上一槽。

[esp-hal]: https://github.com/esp-rs/esp-hal
