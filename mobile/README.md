# 温控器手机端

这是 ESP32-C3 温控器的 Android/iOS 原生壳与共享中文控制界面。Android 1.1 支持设备热点开关与 BLE / Wi-Fi 双通道 OTA；iOS 壳未增加热点开关或 BLE 固件传输，仍使用既有蓝牙授权 + 路由器 Wi-Fi OTA。

## 目录

- `web/`：共享 HTML、CSS、JavaScript 控制界面。
- `android/`：Kotlin + Android WebView + Bluetooth GATT 客户端。
- `ios/`：Swift + WKWebView + CoreBluetooth 客户端。

所有界面资源随应用本地打包，不需要公网字体、CDN 或前端包管理器。Three.js 的经典脚本构建放在 `web/vendor/`，仅在维护该资源时需要重新打包。

## 功能

- 底部导航分为「设备」「调速」「设置」。设备页显示温度、故障及三路实时转速与占空比；调速页显示 3D 主板与接口，物理输出和调速曲线进入二级页修改；设置页放蓝牙连接和探头、配网、升级入口。
- 调速页的主板按 Rev I 接口相对位置绘制，**不是接线图**。拖动可旋转；点选 J3 风扇 A、J6 风扇 B、J2 水泵或 J4 温度探头，进入对应的二级设置。无 WebGL 时使用静态 SVG，图上热点与列表仍可操作。导航本身不发 BLE 命令，也不写入任何配置。
- 顶栏与底部导航按系统安全区留白（状态栏、手势条或刘海）。Android 由原生壳把系统栏内边距注入页面根元素的 `--safe-top` / `--safe-bottom`，iOS 与新版 WebView 走 `env(safe-area-inset-*)`；安全区内绘制的是页面自身的深色渐变，系统栏保持透明，因此顶部不会出现与页面断开的固定色条。
- 按协议服务 UUID 扫描、配对、连接和断开温控器；按分片协议读写配置与状态，并每 1.5 秒轮询一次状态（不依赖通知或 CCCD）。
- 显示温度、故障、三路 RPM/占空比、固件版本和 Wi-Fi 地址。
- 编辑设备名称、超温门限、NTC 供电、三路接线模式、PWM 频率、最小启动占空比、PPR、输出分组及 2–16 个温度曲线节点。
- Android 配对后打开 Wi-Fi 开关，显示 ESP 生成的热点名称和随机 8 位数字密码。手动连接热点，也可经 BLE 提交路由器凭据；路由器密码提交后清空。
- Android 可选「蓝牙」或「Wi-Fi」升级（`.bin` 应用镜像上限 1,966,080 字节）。蓝牙模式直接分帧传输，无需 Wi-Fi；Wi-Fi 模式通过蓝牙申请一次性令牌，再直接向主板上传。选择 Wi-Fi 时，若热点已开启则使用热点地址；要经路由器上传，请先关闭热点。
- 桌面浏览器显示明确的预览说明，不生成模拟设备、温度或在线状态。

## 首次升级到 1.1

先安装新版 Android APK，再更新 Rev I 主板。如果旧固件已经通过路由器联网，可在新版 APK 的「固件升级 → Wi-Fi」上传 `thermal-controller-1.1.0-ota.bin`。旧固件未联网时，可在「设置 → Wi-Fi」先填路由器信息，或按 `../firmware/flash/烧录说明.md` 使用串口更新。新版热点、蓝牙直传需要主板先运行 1.1 固件。OTA 只接受应用镜像，不接受从 `0x0` 烧录的合并镜像。

## 构建

### Android

需要 Android Studio、JDK 17、Android SDK Platform 35，以及本机 Gradle 8.9 或更高版本（仓库不含 Gradle wrapper；已用 8.14 验证）。用 Android Studio 打开 `mobile/android`，或在仓库根目录执行：

```powershell
gradle -p mobile/android :app:assembleDebug
```

Gradle 将 `mobile/web/` 直接作为 Android assets 来源，入口为 `file:///android_asset/index.html`。应用最低支持 Android 8.0（API 26）。

Android 自适应、深色/主题图标和各密度启动位图均使用下文的共享图标源文件。

Android Gradle 插件会拒绝含非 ASCII 字符的项目路径（本工作区路径含中文），此时 `assembleDebug` 在插件应用阶段即失败。请把 `mobile/android` 与 `mobile/web` 复制到纯 ASCII 路径下构建，或在 `gradle.properties` 中设置 `android.overridePathCheck=true`。

### iOS

需要 macOS、Xcode 15 或更新版本。打开 `mobile/ios/ThermoControl.xcodeproj`，选择 `ThermoControl` scheme 和 iOS 设备/模拟器目标后构建。签名到真机需要配置自己的 Apple 开发团队。Xcode 工程将 `mobile/web/` 作为资源文件夹打包到 `Bundle/web/`。

### 桌面预览

可直接打开 `mobile/web/index.html`，或在该目录启动任意本地静态文件服务器。桌面预览只展示空状态和编辑界面；蓝牙、配网、设备状态与 OTA 需要原生应用。

### 启动图标

图标源文件是 [`web/icon.svg`](web/icon.svg)，结合深蓝底、青绿色 PCB 走线和暖橙色温度计。应用内标记与网页图标直接复用 SVG。运行 `python scripts/make-app-icon.py` 可生成 Android 启动资源和 iOS AppIcon；`--check` 校验生成文件。脚本依赖 `resvg-py==0.5.0` 与 Pillow。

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

- `available`、`platform`、`protocol`：桥接可用状态、平台名与协议 UUID（服务 + CONFIG/WIFI/STATUS/CONTROL/OTA）。
- `scan()`、`stopScan()`、`connect(id)`、`disconnect()`。
- `readConfig()`、`saveConfig(config)`、`rename(name)`。
- `sendWifi(ssid, password)`、`authorizeOTA()`。
- `uploadFirmware(ipv4, fileName, base64, token)`。
- `on(eventName, handler)`：订阅设备发现、连接状态、状态轮询、上传进度和错误事件；返回取消订阅函数。

页面另提供 `window.thermoTabs`（不经过原生桥，也不写任何存储）：

- `show(name)`：切到 `'device'`（设备）、`'control'`（调速）或 `'settings'`（设置）；`current()` 返回当前页签。
- `back()`：先退出二级页并回到入口；没有二级页时，从「调速」或「设置」返回「设备」。已在首页则返回 `false`。Android 返回键据此决定是回到首页还是结束应用。

Android 通过 `AndroidBridge.invoke(action, payloadJson, requestId)` 接收调用；iOS 通过 `WKScriptMessageHandler` 的 `thermo` 通道接收 `{id, action, payload}`。原生异步结果调用 `window.thermoNativeResult(id, ok, payload)`，事件调用 `window.thermoNativeEvent(name, payload)`。两端只向打包的本地页面开放桥接，并拦截外部页面导航。

Android 桥新增 `setWifiHotspot({enabled})` 和 `uploadFirmwareBle({fileName,base64})`；`connected` 事件的 `bleOta` 表示设备提供蓝牙 OTA 特征。家庭网络凭据通过原有 `sendWifi` 写入，设备不会在状态回传；热点密码仅在运行期间经加密 BLE 状态公布。OTA token 仅在内存中暂存，并作为 Wi-Fi 原生上传请求头发送。

## 协议与安全边界

- BLE UUID、配置对象、故障码及 OTA 接口以 `protocol/README.md` 为准。仅在 Wi-Fi OTA 前，手机通过加密 BLE 发送 `{"schemaVersion":1,"op":"ota.authorize"}`，再从状态对象取得 `ota.uploadToken`。原生 HTTP 上传请求设置 `Authorization: Bearer <token>`；该上传使用明文 HTTP（非 TLS），Bearer token 即使在可信 LAN 内仍可能被同网段监听者截获，因此不得将接口暴露到公网。授权缺失、过期或设备返回 HTTP 401/403 时，界面提示重新授权。
- 所有完整 JSON 写入使用 `0x01 + uint16 little-endian 总长度` 开始，再发送一个或多个 `0x02 + 1–19 字节数据` 分片；每次写入等待 GATT 响应，末帧的写入响应即最终 ACK。整笔 JSON 写入上限按特征限制：CONFIG 4096、Wi-Fi 256、CONTROL 256 字节；状态读取最大 1024 字节。CONFIG/STATUS 读取先写单字节 `0x03`，再重复读取：`0x04` 表示有后续帧、`0x05` 表示最后一帧，后跟 1–19 字节 UTF-8 JSON。JSON 单次写操作限制为 20 字节，蓝牙 OTA 的独立二进制帧可使用协商后的 MTU（上限 244 字节）。所有分片/读取串行执行；平时状态每 1.5 秒轮询，不使用通知或 CCCD。
- Android 原生单次 GATT 读写超时为 10 秒。超时会断开连接、结束当前及排队的事务；重新连接后可重试。
- 配网发送前按 UTF-8 校验 SSID 最多 32 字节，凭据 JSON 最多 256 字节。
- UART0 救援中，合法 `DOWNLOAD` 执行失败返回 `ERR EXECUTION\r\n`；语法或字符错误才返回 `ERR COMMAND\r\n`。`OK DOWNLOAD GPIO9=LOW RESET\r\n` 仅是复位前应答，不证明已进入 ROM；需另行确认 ROM 握手。
- Wi-Fi OTA 绑定到与设备目标 IPv4 同子网的 Wi-Fi 接口。BLE OTA 无需联网，走已加密的 GATT。两种方式均由设备校验镜像并确认切槽。
- WebView 使用非持久化/禁用 DOM storage；页面没有 `localStorage`、`sessionStorage` 或控制台输出凭据的代码。桌面运行时不会伪造设备在线。

## 当前验证边界

1.1 版通过了 Android `assembleDebug`、Web 语法检查，以及移动视口下的导航、曲线编辑、热点启停与 BLE / Wi-Fi OTA 桥接模拟测试。尚未进行 Android 真机与 Rev I ESP32-C3 的热点连接、双通道整包上传和重启回读；iOS 不在本次验证范围内。
