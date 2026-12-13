**此目录包含温控器固件与手机应用源码。** 固件使用 **Rust**（esp-hal，目标 `riscv32imc-unknown-none-elf` / ESP32-C3）编译；手机端为 Android/iOS 原生壳加共享 Web 控制界面。

## 目录

- `firmware/`：Rust 固件工作区。`thermal-core` 是纯逻辑库（主机可测），`thermal-controller` 是 ESP32-C3 二进制。接口契约见 `firmware/INTERFACES.md`，构建说明见 `firmware/README.md`。
- `protocol/README.md`：手机与固件共用的 BLE、JSON、设备热点 HTTP、OTA 与 UART 协议 v1。
- `mobile/`：Android/iOS 壳与共享控制界面，说明见 `mobile/README.md`。
- `Rev I 固件交接.md`：板级引脚及电气定义（引脚固定映射的权威来源）。

## 1.1.5 无线行为

- 固件仅支持设备 Wi-Fi 热点（AP-only），不连接家庭路由器；新版 App 移除家庭路由器 Wi-Fi 设置。
- 配对后在 App 里启停热点。首次无开关记录时默认关闭，重启恢复已保存的设定；是否已启动以 `wifi.apActive` 为准。每次启动热点都重新生成 WPA2 8 位数字密码和 SSID 随机会话后缀。
- 手机加入当前热点后，通过 DHCP 自动获取地址；设备地址为 `192.168.4.1`。热点仅供单台手机本地直连，不提供互联网接入。Android App 在「设置 → 固件升级」页启停热点并一键连接设备 Wi-Fi，通过设备热点上传固件，由蓝牙签发授权；iOS 需在系统 Wi-Fi 设置中手动连接。App 的「设置 → 诊断日志」可查看并导出排障记录。

## 构建固件

在 `firmware/` 目录执行。需要 Rust stable（≥1.100）与 `riscv32imc-unknown-none-elf` 目标：

```powershell
rustup target add riscv32imc-unknown-none-elf
cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf
```

带无线（BLE 配置、状态轮询、蓝牙 OTA 与设备热点 HTTP/OTA）：

```powershell
cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf --features radio
```

在仓库根目录运行 `./scripts/build-firmware.ps1 -Image` 可生成**不含无线**的应用镜像。需要无线镜像时，先用上面的 `radio` 命令构建，再按 `firmware/README.md` 导出镜像。

切换 feature 后需重新构建。详细 BLE 日志默认不编译，排障时才额外启用 `ble-trace`。

## 主机测试

在 `firmware/` 运行 `cargo test -p thermal-core`，或在仓库根目录运行 `./scripts/run-host-tests.ps1`。

## 烧录与恢复

镜像生成与烧录流程见 `firmware/README.md`。双 OTA 分区各 1.875 MiB；设备配置、BLE 配对信息及热点开关保存在 `storage`，不是 `nvs`。升级不改变原存储布局，不读取也不删除原有路由器凭据。

UART0 的 `DOWNLOAD` 会尝试拉低 GPIO9 并触发复位。`OK DOWNLOAD GPIO9=LOW RESET` 是复位前应答，不能证明已进入 ROM 下载模式，必须另行确认实机 ROM 握手。

## 板级边界

两线/三线负载通过 **EN 供电线斩波 PWM** 调速（`GPIO5 = PUMP_EN`、`GPIO6 = FAN_EN`；非反相，占空比 = 导通比例，0% 断电、100% 全速），四线负载走接口第 4 脚的反相开漏 PWM。两只风扇共用 `FAN_EN`，因此同为两/三线时必须归入同一组、只能同速；四线与两/三线混装时 `FAN_EN` 钉在 100%（两/三线那路因此失去调速）。**电源侧斩波的实际效果必须上板用示波器验证**：若 EN 是带软启动的负载开关，高频斩波会被平滑，只能低频（100–1000 Hz 量级）；两/三线负载在斩波下的 FG 测速也可能不可用。探头、风扇、水泵的具体阈值、频率、启动占空比与 PPR 必须按硬件和负载规格配置。上板验证清单见交接文档；主机代码通过不能替代电气安全与热验证。

1.1.5 的 Android 热点 OTA 整包上传、切槽和版本回读仍待实机验证。
