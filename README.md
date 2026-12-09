**此目录包含温控器固件与手机应用源码。** 固件使用 **Rust**（esp-hal，目标 `riscv32imc-unknown-none-elf` / ESP32-C3）编译；手机端为 Android/iOS 原生壳加共享 Web 控制界面。

## 目录

- `firmware/`：Rust 固件工作区。`thermal-core` 是纯逻辑库（主机可测），`thermal-controller` 是 ESP32-C3 二进制。接口契约见 `firmware/INTERFACES.md`，构建说明见 `firmware/README.md`。
- `protocol/README.md`：手机与固件共用的 BLE、JSON、Wi-Fi OTA、UART 协议 v1。
- `mobile/`：Android/iOS 壳与共享控制界面，说明见 `mobile/README.md`。
- `Rev I 固件交接.md`：板级引脚及电气定义（引脚固定映射的权威来源）。

## 构建固件

需要 Rust stable（≥1.100）与 `riscv32imc-unknown-none-elf` 目标：

```powershell
rustup target add riscv32imc-unknown-none-elf
cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf
```

带无线（BLE 配网、状态轮询与局域网 OTA）：

```powershell
cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf --features radio
```

在 `firmware/` 目录内执行，或用脚本：

```powershell
scripts/build-firmware.ps1 -Image   # 构建并生成可烧录 .bin
```

实测产物：默认构建 139,696 B，`--features radio` 849,952 B（OTA 槽上限 1,966,080 B）。
两种构建输出同一路径，切换 feature 后需重新构建。

## 主机测试

```powershell
cargo test -p thermal-core
# 或
scripts/run-host-tests.ps1
```

## 烧录

生成镜像并烧写（首次切换分区表需完整擦除）：

```powershell
espflash erase-flash --chip esp32c3
espflash write-bin 0x0 bootloader.bin
espflash flash --chip esp32c3 --partition-table firmware/partitions.csv firmware/thermal-controller.bin
```

双 OTA 分区各 1.875 MiB，配置与 Wi-Fi 凭据保存在 `nvs` 分区。UART0 的 `DOWNLOAD` 命令会把 GPIO9 拉低并复位，从而进入 ROM 下载模式，无需手动短接 BOOT。

## 板级边界

两线负载仅支持电源启停。电源侧 PWM 在首板实测通过前保持关闭。探头、风扇、水泵的具体阈值、频率、启动占空比与 PPR 必须按硬件和负载规格配置。上板验证清单见交接文档；主机代码通过不能替代电气安全与热验证。
