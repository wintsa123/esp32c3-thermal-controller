# 温控器手机端

这是 ESP32-C3 温控器的 Android/iOS 原生壳与共享中文控制界面。手机通过 BLE 配置设备，通过同一 Wi-Fi 网段的 HTTP 接口上传 ESP-IDF 固件。

## 目录

- `web/`：共享 HTML、CSS、JavaScript 控制界面。
- `android/`：Kotlin + Android WebView + Bluetooth GATT 客户端。
- `ios/`：Swift + WKWebView + CoreBluetooth 客户端。

所有界面资源随应用本地打包，不需要公网字体、前端包管理器或 JavaScript 第三方库。

## 功能

- 按协议服务 UUID 扫描、配对、连接和断开温控器；按分片协议读写配置与状态，并每 1.5 秒轮询一次状态（不依赖通知或 CCCD）。
- 显示温度、故障、三路 RPM/占空比、固件版本和 Wi-Fi 地址。
- 编辑设备名称、超温门限、NTC 供电、三路接线模式、PWM 频率、最小启动占空比、PPR、输出分组及 2–16 个温度曲线节点。
- 发送 Wi-Fi 凭据；密码在提交后清空，不写入 Web storage 或日志。
- 选择不超过 1,966,080 字节的 `.bin` 镜像；先发送 `ota.authorize`，等待状态中的 `ota.uploadToken`，再以 `Authorization: Bearer <token>` 向设备 `POST /api/v1/ota`，显示上传进度。
- 桌面浏览器显示明确的预览说明，不生成模拟设备、温度或在线状态。

## 构建

### Android

需要 Android Studio、JDK 17、Android SDK Platform 35，以及本机 Gradle 8.9 或更高版本（仓库不含 Gradle wrapper；已用 8.14 验证）。用 Android Studio 打开 `mobile/android`，或在仓库根目录执行：

```powershell
gradle -p mobile/android :app:assembleDebug
```

Gradle 将 `mobile/web/` 直接作为 Android assets 来源，入口为 `file:///android_asset/index.html`。应用最低支持 Android 8.0（API 26）。

Android Gradle 插件会拒绝含非 ASCII 字符的项目路径（本工作区路径含中文），此时 `assembleDebug` 在插件应用阶段即失败。请把 `mobile/android` 与 `mobile/web` 复制到纯 ASCII 路径下构建，或在 `gradle.properties` 中设置 `android.overridePathCheck=true`。

### iOS

需要 macOS、Xcode 15 或更新版本。打开 `mobile/ios/ThermoControl.xcodeproj`，选择 `ThermoControl` scheme 和 iOS 设备/模拟器目标后构建。签名到真机需要配置自己的 Apple 开发团队。Xcode 工程将 `mobile/web/` 作为资源文件夹打包到 `Bundle/web/`。

### 桌面预览

可直接打开 `mobile/web/index.html`，或在该目录启动任意本地静态文件服务器。桌面预览只展示空状态和编辑界面；蓝牙、配网、设备状态与 OTA 需要原生应用。

## 权限与平台行为

### Android

- Android 12/API 31 及以上运行时请求 `BLUETOOTH_SCAN` 与 `BLUETOOTH_CONNECT`。
- Android 11/API 30 及以下扫描时请求位置权限；系统蓝牙必须开启。
- Manifest 声明了访问网络和网络状态权限。OTA 使用明文 HTTP，代码只接受设备状态中的 IPv4，并要求该地址与当前 Wi-Fi 接口处于同一子网；HTTP 重定向关闭。
- Android 先要求系统完成 Bond 配对，再通过 CONFIG 的 `0x03` 快照读取触发/确认加密。Android 公共 GATT API 不提供通用的“当前链路已加密”查询；ESP32 必须为协议特征配置加密读/写权限，拒绝未加密访问。

### iOS

- 首次使用时，系统会询问蓝牙访问权限；`NSBluetoothAlwaysUsageDescription` 说明用途。
- CoreBluetooth 没有供中央设备主动调用的 `createBond` API，也不暴露通用链路加密状态。本客户端在发现服务后对受保护的 CONFIG 执行 `0x03` 快照读取来触发系统配对；快照读取成功后才开放后续 BLE 操作。ESP32 仍必须强制所有协议特征使用加密权限。
- OTA 首次访问局域网时可能出现本地网络授权提示。`NSAllowsLocalNetworking` 仅用于本地 HTTP 固件上传，不启用任意公网 HTTP。
- 文件选择由 WKWebView 的 HTML 文件输入控件交给系统文件选择界面。

## Web 与原生桥接 API

共享页面提供 `window.thermoBridge`：

- `available`、`platform`、`protocol`：桥接可用状态、平台名与五个协议 UUID（服务 + CONFIG/WIFI/STATUS/CONTROL 四个特征）。
- `scan()`、`stopScan()`、`connect(id)`、`disconnect()`。
- `readConfig()`、`saveConfig(config)`、`rename(name)`。
- `sendWifi(ssid, password)`、`authorizeOTA()`。
- `uploadFirmware(ipv4, fileName, base64, token)`。
- `on(eventName, handler)`：订阅设备发现、连接状态、状态轮询、上传进度和错误事件；返回取消订阅函数。

Android 通过 `AndroidBridge.invoke(action, payloadJson, requestId)` 接收调用；iOS 通过 `WKScriptMessageHandler` 的 `thermo` 通道接收 `{id, action, payload}`。原生异步结果调用 `window.thermoNativeResult(id, ok, payload)`，事件调用 `window.thermoNativeEvent(name, payload)`。两端只向打包的本地页面开放桥接，并拦截外部页面导航。

桥接动作名为 `scan`、`stopScan`、`connect`、`disconnect`、`readConfig`、`saveConfig`、`sendWifi`、`rename`、`authorizeOTA`、`uploadFirmware`。Wi-Fi 写入只向 `a34f...0002` 发 `{ssid,password}`；密码不回传、不持久化、不记录日志。OTA token 只在页面内存中暂存，并作为原生上传请求头发送；原生层不写入 token 存储。

## 协议与安全边界

- BLE UUID、配置对象、故障码及 OTA 接口以 `protocol/README.md` 为准。OTA 前，手机通过加密 BLE 发送 `{"schemaVersion":1,"op":"ota.authorize"}`，再从状态对象取得 `ota.uploadToken`。原生 HTTP 上传请求设置 `Authorization: Bearer <token>`；该上传使用明文 HTTP（非 TLS），Bearer token 即使在可信 LAN 内仍可能被同网段监听者截获，因此不得将接口暴露到公网。授权缺失、过期或设备返回 HTTP 401/403 时，界面提示重新授权。
- 所有完整 JSON 写入使用 `0x01 + uint16 little-endian 总长度` 开始，再发送一个或多个 `0x02 + 1–19 字节数据` 分片；每次写入等待 GATT 响应，末帧的写入响应即最终 ACK。整笔 JSON 写入上限按特征限制：CONFIG 4096、Wi-Fi 256、CONTROL 256 字节；状态读取最大 1024 字节。CONFIG/STATUS 读取先写单字节 `0x03`，再重复读取：`0x04` 表示有后续帧、`0x05` 表示最后一帧，后跟 1–19 字节 UTF-8 JSON。每次写操作限制为 20 字节，所有分片/读取作为单笔串行事务执行；状态每 1.5 秒轮询，不使用通知或 CCCD。
- Android 原生单次 GATT 读写超时为 10 秒。超时会断开连接、结束当前及排队的事务；重新连接后可重试。
- 配网发送前按 UTF-8 校验 SSID 最多 32 字节，凭据 JSON 最多 256 字节。
- UART0 救援中，合法 `DOWNLOAD` 执行失败返回 `ERR EXECUTION\r\n`；语法或字符错误才返回 `ERR COMMAND\r\n`。`OK DOWNLOAD GPIO9=LOW RESET\r\n` 仅是复位前应答，不证明已进入 ROM；需另行确认 ROM 握手。
- OTA 文件只在设备返回的 IPv4 同网段检查通过后发送。手机检查 BLE 连接、Wi-Fi 状态、文件大小与 token；设备仍需独立验证 token、镜像类型、镜像校验、长度和 OTA 分区切换。
- WebView 使用非持久化/禁用 DOM storage；页面没有 `localStorage`、`sessionStorage` 或控制台输出凭据的代码。桌面运行时不会伪造设备在线。

## 当前验证边界

已通过 `node --check mobile/web/app.js`；Android `assembleDebug` 已在纯 ASCII 路径的临时副本中通过（Gradle 8.14、JDK 17、Android SDK 35），产物 assets 内含 `index.html`、`app.js`、`styles.css`；`swiftc -parse` 通过（仅语法解析，未做类型检查）。Android/iOS 真机 BLE 互通、局域网 OTA 与 iOS 的 Xcode 构建尚未验证。逐项证据见 `AUDIT.md`。