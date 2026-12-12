# 温控器手机端

这是 ESP32-C3 温控器的 Android/iOS 原生壳与共享中文控制界面。两端均可通过蓝牙控制设备热点，不提供家庭网络配网。Android 通过设备热点上传固件，蓝牙用于申请 OTA 授权；iOS 暂不支持 OTA。

## 目录

- `web/`：共享 HTML、CSS、JavaScript 控制界面。
- `android/`：Kotlin + Android WebView + Bluetooth GATT 客户端。
- `ios/`：Swift + WKWebView + CoreBluetooth 客户端。

所有界面资源随应用本地打包，不需要公网字体、CDN 或前端包管理器。Three.js 的经典脚本构建放在 `web/vendor/`，仅在维护该资源时需要重新打包。

## 功能

- 底部导航分为「设备」「调速」「设置」。设备页显示温度、故障及三路实时转速与占空比；调速页显示 3D 主板与接口，物理输出和调速曲线进入二级页修改；设置页提供蓝牙连接、设备热点、固件升级和诊断日志入口。
- 调速页的主板按 Rev I 接口相对位置绘制，**不是接线图**。拖动可旋转；点选 J3 风扇 A、J6 风扇 B、J2 水泵或 J4 温度探头，进入对应的二级设置。无 WebGL 时使用静态 SVG，图上热点与列表仍可操作。输出详情仅保存当前接口。在 App 回读确认接线后，该接口会出现在调速曲线页。与同组接口的 PWM 频率不同时，当前接口会分到独立组。
- 顶栏与底部导航按系统安全区留白（状态栏、手势条或刘海）。Android 由原生壳把系统栏内边距注入页面根元素的 `--safe-top` / `--safe-bottom`，iOS 与新版 WebView 走 `env(safe-area-inset-*)`；安全区内绘制的是页面自身的深色渐变，系统栏保持透明，因此顶部不会出现与页面断开的固定色条。
- 按协议服务 UUID 扫描、配对、连接和断开温控器；按分片协议读写配置与状态，并每 1.5 秒轮询一次状态（不依赖通知或 CCCD）。打开 App 后在首帧渲染完成时自动扫描：只发现一台温控器时自动连接（已配对设备无需再手动点「配对并连接」），发现多台时停止自动扫描并提示在列表中选择，15 秒内未发现设备则停止扫描并提示手动重试。用户手动断开或手动扫描后本次页面会话不再自动连接；从后台回到前台仍未连接时会再尝试一次。
- 显示温度、故障、三路 RPM/占空比和固件版本；设备热点开启后可查看连接信息。
- 编辑超温门限、NTC 供电、三路接线模式、PWM 频率、最小启动占空比、PPR、输出分组及 2–16 个温度曲线节点。负载接线按线数选择（两根线 / 三根线 / 四根线），选三线时右侧再选第三根线是测速（FG）还是 PWM 控制线；字段标题右侧的「?」说明每种接线的引脚含义。设置页不再提供设备改名入口（原生 `rename` 桥接动作保留兼容）。
- App 不会自动开启热点。采用独立热点的新固件首次上电默认关闭，有已保存的设定时由固件恢复。用户通过开关请求启停，界面回读 `wifi.enabled`（设备设定）和 `wifi.apActive`（实际运行态），并提示 `wifi.error` 报告的运行失败。热点成功开启后显示 ESP 返回的名称和 8 位数字密码，由用户在手机 Wi-Fi 设置中手动连接。
- Android 通过设备热点升级（`.bin` 应用镜像上限 1,966,080 字节）。保持蓝牙连接，手机在系统 Wi-Fi 设置中连上设备热点后再上传。
- 「设置 → 诊断日志」显示当前 App 会话记录并导出 TXT。Android 在通过热点归属校验后遇到上传失败，会尝试同时读取 ESP 的 `/log`。
- 桌面浏览器显示明确的预览说明，不生成模拟设备、温度或在线状态。

## 运行统计、AI 曲线与本地方案

「运行统计」是二级页。顶部区分实时温度、各路输出百分比和实测 RPM；下方可切换风扇 A、风扇 B、水泵，查看有样本的 5 °C 温区、样本数、平均输出百分比、有效测速样本数和平均 RPM。没有测速数据时显示「无测速」，而不是 0 RPM。统计用可选加密 BLE 特征按输出读取，不增加实时状态轮询的内容。统计可在手机离线时继续积累，但断电或温控参数变更后重新开始；它不是带时间戳的历史明细。

### 导出与导入

- 可一键复制 JSON，也可保存为文件。导出包含当前分组、曲线、保护上限、温区统计和 AI 回传格式说明；不含热点密码、OTA 令牌或设备唯一标识。App 不会自动向 AI 发送任何数据。
- 统计反映的是**当前曲线下观察到的使用情况**，不是风量或能耗测试。样本不足的温区不能据此宣称已优化，生成曲线也不能削弱设备自身的故障保护。
- AI 回传只允许如下 JSON 结构。节点顺序为 `[温度 °C, 占空比 %]`；用设备当前的分组 ID，不提供接线、频率或保护设置：

```json
{"schemaVersion":1,"groups":[{"id":"fan_group","curve":[[25,0],[35,25],[60,100]]}]}
```

- 可粘贴 JSON 或选取文件。App 在确认前预览新旧曲线；拒绝未知/重复分组、未知字段、非有限数值、乱序或越界节点。确认后用当前设备的组成员组装 `curves.replace`，只提交一笔 CONFIG 事务，仅替换列出的组曲线。以设备回读为成功依据；回读失败或不匹配时提示未确认，不凭 ACK 报成功，不自动重写。

### 手机本地方案

- 每台设备最多保存 **8 套**命名曲线方案，支持从当前配置保存、改名、删除和切换。方案只存手机，不额外占用 ESP 配置空间。
- 切换复用曲线导入的预览、校验、单笔写入和回读。若当前分组成员与保存方案时不同，阻止套用并提示原因，不自动改分组或接线。

### 风扇自检与暂时满速

- 自检只面向接有 FG 的三线或四线风扇。固件满速运行 10 秒，排除前 3 秒起转段，只取后续完整测速窗口的最高 RPM。没有有效脉冲时显示「未读到测速信号，请检查接线和 PPR」。
- 可独立 PWM 调速的四线或独立 PWM 风扇可按 A/B 单口暂时满速，最长 30 秒，界面显示倒计时和「恢复自动」。若共享供电无法维持其他无独立速度控制的输出状态，不提供该单口满速。两线/三线由固件对 EN 供电线斩波调速（占空比即导通比例，0% 断电、100% 全速）：风扇 A/B 共用同一路风扇电源，任一路使用两线或三线时两者必须归入同一个组（否则设备按 `fan_en_group` 拒绝配置），自检会让另一口同时上电，不提供单口满速。
- 进度、退出与结果读自加密 `STATUS.temporaryFan`。固件负责超时、断线及保护时退出，原保护优先；暂控不覆盖已保存曲线，不强制水泵满速，并与 OTA、配置写入互斥。

## 从旧固件升级

新版 App 不依赖旧的家庭配网特征 `…0002`。旧固件即使仍提供可写特征，或新固件仅保留占位，App 都不会访问它。仅支持路由器升级的旧固件无法用新版 App 更新；请按 `../firmware/flash/烧录说明.md` 通过串口更新。已支持热点归属校验的设备可用 Android App 上传。OTA 只接受应用镜像，不接受从 `0x0` 烧录的合并镜像。

旧固件缺少运行统计或临时风扇能力时，仍可连接和使用原有调速；新增功能不可用时提示升级，不尝试旧式全量 CONFIG 写入来替代曲线事务。本轮先验收 Android。共享 HTML 在没有新增原生桥接能力的壳中隐藏对应操作，不把 Android 验收结果视为 iOS 已通过。

## Android 在线更新

应用的 APK、HTML 与 Rev I 固件可独立查询更新。APK 与 HTML 各自检查、各自下载，下载进度显示在对应行内，安装 APK 的入口始终留在 APK 行。更新源配置、签名和上传步骤见 [在线更新发布](UPDATE_RELEASE.md)。未配置更新源时仍可按原方式离线使用。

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

可直接打开 `mobile/web/index.html`，或在该目录启动任意本地静态文件服务器。桌面预览只展示空状态和编辑界面；蓝牙、热点控制、设备状态与 OTA 需要原生应用。

### 启动图标

图标源文件是 [`web/icon.svg`](web/icon.svg)，结合深蓝底、青绿色 PCB 走线和暖橙色温度计。应用内标记与网页图标直接复用 SVG。运行 `python scripts/make-app-icon.py` 可生成 Android 启动资源和 iOS AppIcon；`--check` 校验生成文件。脚本依赖 `resvg-py==0.5.0` 与 Pillow。

## 权限与平台行为

### Android

- Android 12/API 31 及以上运行时请求 `BLUETOOTH_SCAN` 与 `BLUETOOTH_CONNECT`。
- Android 11/API 30 及以下扫描时请求位置权限；系统蓝牙必须开启。
- Manifest 声明了访问网络和网络状态权限。热点 OTA 使用明文 HTTP，只接受加密 BLE 状态回读的 `wifi.apIpv4`。证明与上传绑定到同一个 Wi-Fi 网络，禁用代理和重定向。
- Android 先要求系统完成 Bond 配对，再通过 CONFIG 的 `0x03` 快照读取触发/确认加密。Android 公共 GATT API 不提供通用的“当前链路已加密”查询；ESP32 必须为协议特征配置加密读/写权限，拒绝未加密访问。

### iOS

- 首次使用时，系统会询问蓝牙访问权限；`NSBluetoothAlwaysUsageDescription` 说明用途。
- CoreBluetooth 没有供中央设备主动调用的 `createBond` API，也不暴露通用链路加密状态。本客户端在发现服务后对受保护的 CONFIG 执行 `0x03` 快照读取来触发系统配对；快照读取成功后才开放后续 BLE 操作。ESP32 仍必须强制所有协议特征使用加密权限。
- 支持通过加密 BLE 控制和查看设备热点。iOS 壳未实现热点归属校验与绑定到指定 Wi-Fi 网络的上传，也未实现 BLE 固件传输；原路由器 OTA 通道不再开放。升级请使用 Android 或串口。

## Web 与原生桥接 API

共享页面提供 `window.thermoBridge`：

- `available`、`platform`、`protocol`：桥接可用状态、平台名与协议 UUID（服务 + CONFIG/STATUS/CONTROL）。
- `scan()`、`stopScan()`、`connect(id)`、`disconnect()`。
- `readConfig()`、`saveConfig(config)`；`rename(name)` 保留兼容，设置页已不再提供设备改名入口。
- `setWifiHotspot(enabled)`：提交热点设置命令；最终状态以设备回读为准。
- `authorizeOTA()`、`uploadFirmware(ipv4, fileName, base64, token)`：仅 Android。
- 固件升级页的「停止传输」按钮调用原生动作 `cancelUpload`（Wi-Fi 与蓝牙共用）：传输期间中止上传（Wi-Fi 关闭 socket、蓝牙回 `0x04` 中止帧），字节发完后进入校验与切槽阶段则拒绝并提示「设备正在刷写，不能中断。」；没有上传时返回「当前没有进行中的传输。」。
- `on(eventName, handler)`：订阅设备发现、连接状态、状态轮询、上传进度和错误事件；返回取消订阅函数。

页面另提供 `window.thermoTabs`（不经过原生桥，也不写任何存储）：

- `show(name)`：切到 `'device'`（设备）、`'control'`（调速）或 `'settings'`（设置）；`current()` 返回当前页签。
- `back()`：先退出二级页并回到入口；没有二级页时，从「调速」或「设置」返回「设备」。已在首页则返回 `false`。Android 返回键据此决定是回到首页还是结束应用。

Android 通过 `AndroidBridge.invoke(action, payloadJson, requestId)` 接收调用；iOS 通过 `WKScriptMessageHandler` 的 `thermo` 通道接收 `{id, action, payload}`。原生异步结果调用 `window.thermoNativeResult(id, ok, payload)`，事件调用 `window.thermoNativeEvent(name, payload)`。两端只向打包的本地页面开放桥接，并拦截外部页面导航。

两端使用 `setWifiHotspot({enabled})` 通过 CONTROL 特征发送 `wifi.setEnabled`。设备无法保存设定时，GATT 写入返回失败；设备无法实际启停时，在回读中报告 `wifi.error`。热点密码仅在运行期间经加密 BLE 状态提供。按设备保存的接线确认记录存在手机原生存储。接线参数与出厂默认值不同的旧配置会继续显示在曲线页。对于沿用默认值的接口，换手机后需要重新确认接线。

## 协议与安全边界

- BLE UUID、配置对象、故障码及 OTA 接口以 `protocol/README.md` 为准。仅在 Wi-Fi OTA 前，手机通过加密 BLE 发送 `{"schemaVersion":1,"op":"ota.authorize"}`，再从状态对象取得 `ota.uploadToken`。原生 HTTP 上传请求设置 `Authorization: Bearer <token>`；该上传使用明文 HTTP（非 TLS），Bearer token 即使在可信 LAN 内仍可能被同网段监听者截获，因此不得将接口暴露到公网。授权缺失、过期或设备返回 HTTP 401/403 时，界面提示重新授权。
- 所有完整 JSON 写入使用 `0x01 + uint16 little-endian 总长度` 开始，再发送一个或多个 `0x02 + 1–19 字节数据` 分片；每次写入等待 GATT 响应，末帧的写入响应即最终 ACK。整笔 JSON 写入上限按特征限制：CONFIG 4096、CONTROL 256 字节；状态读取最大 1024 字节。CONFIG/STATUS 读取先写单字节 `0x03`，再重复读取：`0x04` 表示有后续帧、`0x05` 表示最后一帧，后跟 1–19 字节 UTF-8 JSON。JSON 单次写操作限制为 20 字节，固件文件通过热点传输。所有分片/读取串行执行；平时状态每 1.5 秒轮询，不使用通知或 CCCD。
- Android 连接阶段最多等待系统配对 60 秒，随后最多等待 GATT 及首次 CONFIG 快照 45 秒；两段都成功后才显示「蓝牙已连接」。单次 GATT 读写超时为 10 秒。超时会断开连接、结束当前及排队的事务；重新连接后可重试。
- UART0 救援中，合法 `DOWNLOAD` 执行失败返回 `ERR EXECUTION\r\n`；语法或字符错误才返回 `ERR COMMAND\r\n`。`OK DOWNLOAD GPIO9=LOW RESET\r\n` 仅是复位前应答，不证明已进入 ROM；需另行确认 ROM 握手。
- Wi-Fi OTA 只在设备热点运行时可用；Android 在上传前先验证热点对端持有 BLE 签发的 OTA 令牌。设备校验镜像后切换启动分区。
- WebView 使用非持久化/禁用 DOM storage；页面没有 `localStorage`、`sessionStorage` 或控制台输出凭据的代码。桌面运行时不会伪造设备在线。

## Android 验收清单

以下为本轮新增功能的待测项目，不是通过记录。实板发布门槛另见 [固件验收](../firmware/VERIFICATION.md#93-rev-i-实板发布门槛)。

- [ ] 配对后打开运行统计并切换三路。对照状态与统计快照，核对实时和平均值分栏、空统计、有效样本数及「无测速」。缺少可选特征时仍可连接和调速，新功能提示升级；不支持新桥接的旧壳隐藏对应操作。
- [ ] 一键复制、保存文件，再从剪贴板粘贴或选取文件。抽查导出字段，不含热点密码、OTA 令牌或设备唯一标识，也没有自动上传。核对新旧曲线预览，未确认时不得写入设备。
- [ ] 测试非法 JSON、错误版本、未知/重复组、额外字段、非有限数值、乱序与越界点；全部在写入前拒绝。有效导入只发一笔 CONFIG 并回读；模拟回读失败和读回不匹配，不得提示成功或自动重写。比对接线、频率、校准及保护值未变。
- [ ] 保存、改名、删除和切换方案，检查第 9 套的上限提示、App 重启后仍在和不同设备间隔离。改变组成员后尝试套用，应拒绝并说明原因。
- [ ] 分别检查自检结果、无有效测速提示、满速倒计时、「恢复自动」、断线和保护退出；操作对象仅为风扇 A/B；确认 `fan.stop` 不携带 `output`，并核对互斥及共享供电受限时的不可用提示。
- [ ] App 冷启动后自动扫描：只发现一台温控器时自动连接，不再需要手动点「配对并连接」；发现多台时停止自动扫描并在列表中提示选择；15 秒内未发现设备时停止扫描并提示手动重试。手动断开或手动扫描后本次会话不再自动连，回前台仍未连接时会再试一次。注意原生 `startScan()` 会先发一次 `scanState{scanning:false}`，不能据此判定扫描失败。
- [ ] 风扇与水泵的负载接线按线数选择；三线右侧可选测速（FG）或 PWM 控制线，水泵三线只有 PWM；切换时频率默认值与接线说明同步更新，保存后以设备回读为准。
- [ ] 更新中心 APK 下载进度显示在 APK 行内、HTML 进度在 HTML 行内；下载完成后「安装 APK」仍留在 APK 行，不与 HTML 行按钮混排。

## 当前验证边界

蓝牙连接、热点与 OTA 的桥接回归可在仓库根目录运行 `node --test scripts/test-mobile-ble-bridge.cjs`（Node.js 22）。这组测试模拟原生回执，不替代真机配对与 GATT 验证。

1.1.5 已通过 Web 语法检查、桥接模拟与 Android Debug APK 构建。Android 热点整包上传、重启回读和 iOS 系统分享仍需真机验证。
