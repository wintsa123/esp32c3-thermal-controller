# 手机端（`mobile/**`）与协议 v1 一致性审计报告

- 任务：`task-5`「手机端与协议 v1 一致性审计与修复」（独立审计 + 最小修复）
- 权威基线：`protocol/README.md`（协议 v1）；需求背景：`approved-plan.md`
- 审计对象：`mobile/web/{app.js,index.html,styles.css}`、`mobile/android/app/src/main/java/com/thermocontrol/mobile/MainActivity.kt`、
  `mobile/android/app/src/main/{AndroidManifest.xml,res/values/styles.xml}`、`mobile/android/{build.gradle.kts,settings.gradle.kts,app/build.gradle.kts}`、
  `mobile/ios/ThermoControl/{MainViewController.swift,AppDelegate.swift,Info.plist}`、`mobile/ios/ThermoControl.xcodeproj/project.pbxproj`、`mobile/README.md`
- 方法：逐条 `read` + `ripgrep` 核对，结论仅以 `文件:行号` 证据支撑；不做无证据推断
- 环境：Windows；node v22.23.2；JDK 17.0.18（Temurin）；PATH 无 `gradle`、无 `kotlinc`；本机缓存有 Gradle 8.14 发行版与 AGP 8.7.3 / Kotlin 2.0.21 依赖；Android SDK Platform 35 + build-tools 35 存在；Swift 6.2.4（Windows 工具链）
- 写入范围：仅 `mobile/**`。未修改 `firmware/**`、`protocol/**`、根 `README.md`、`scripts/**`、`.gitignore`

## 1. 结论汇总

> 本报告第 1–5 节是 task-5（与协议 v1 一致性审计）的结论；第 6 节是 task-6（协议定稿后的对齐：名称按字符计、CONTROL 结构、OTA 状态码）。全文行号均已重定位到当前修订。

| # | 检查项 | 结论 |
|---|--------|------|
| 1 | UUID 一致性（服务 + CONFIG/WIFI/STATUS/CONTROL） | 通过（另有 1 处文档措辞错误，已修） |
| 2 | BLE 分帧（`0x01`+uint16 LE、`0x02`+1..19、`0x03` 快照、`0x04`/`0x05` 分片、≤20 B、串行、错误重试、不使用通知/CCCD） | 通过 |
| 3 | 特征上限（CONFIG 4096、WIFI 256、CONTROL 256、STATUS 读取 1024）、SSID ≤32 UTF-8 字节、凭据不回显/不落盘/不进日志 | **修复前不通过**（4 处仅按 65535 校验），已修 |
| 4 | 配置/状态对象字段、`schemaVersion: 1`、输出 ID、故障串、`temperatureC` 可为 null、`ota.*` | 通过 |
| 5 | OTA 流程（authorize → 轮询取 token → 明文 HTTP `POST /api/v1/ota` + Bearer、≤1,966,080 B、同子网、无重定向、token 仅页面内存） | 通过 |
| 6 | 状态轮询 1.5 s；桌面预览不伪造设备 | 通过 |
| 7 | `node --check`；Android 构建；Swift 语法 | `node --check` 通过；`swiftc -parse` 通过；`assembleDebug` 在 ASCII 临时副本中通过；就地构建被 AGP 非 ASCII 路径检查拒绝（已补注到 `mobile/README.md`） |

## 2. 逐条证据

### 2.1 UUID 一致性 — 通过

| 位置 | 证据 | 与协议 |
|------|------|--------|
| `protocol/README.md:7-12` | 服务 `a34f0000-…`、CONFIG `…0001`、WIFI `…0002`、STATUS `…0003`、CONTROL `…0004` | 基线 |
| `mobile/web/app.js:5-9` | 五个 UUID 字符串逐一相同 | 一致 |
| `MainActivity.kt:737-741` | `UUID.fromString(...)` 五个全同 | 一致 |
| `MainViewController.swift:26-30` | `CBUUID(string:)` 五个全同 | 一致 |
| `mobile/README.md:73` | Wi-Fi 只写 `a34f...0002` | 一致 |
| `mobile/README.md:64` | 称 `thermoBridge.protocol` 为“四个协议 UUID” | **不一致**：`app.js:5-9` 与 `app.js:547` 实际暴露 5 个（服务 + 4 特征）→ 已修 |

### 2.2 BLE 分帧 — 通过

写入路径：

| 要求 | Android 证据 | iOS 证据 |
|------|--------------|----------|
| 先单独写 `0x01 + uint16 LE 长度` | `MainActivity.kt:605`（`byteArrayOf(0x01, size and 0xff, size ushr 8 …)`） | `MainViewController.swift:600-602` |
| 随后 `0x02 + 1..19` 分片 | `MainActivity.kt:610-614`（`minOf(19, …)`、`frame[0] = 0x02`） | `MainViewController.swift:609-611`（`min(19, …)`、`Data([0x02])`） |
| 单次写 ≤20 字节 | `MainActivity.kt:691` | `MainViewController.swift:679` |
| 每个分片等待写响应；**末片写响应 = JSON 已通过语法与取值校验并被设备接受**（`protocol/README.md:33`：配置的应用与持久化随后在毫秒级完成，故写入后如需确认应重新读取配置或状态，手机端不假定同连接上立即可见） | `MainActivity.kt:693`（`WRITE_TYPE_DEFAULT`）、完成回调在末片后 `MainActivity.kt:618` | `MainViewController.swift:696`（`.withResponse`）、`MainViewController.swift:617` |

读取路径：

| 要求 | Android 证据 | iOS 证据 |
|------|--------------|----------|
| 先写单字节 `0x03` 建快照 | `MainActivity.kt:569` | `MainViewController.swift:553` |
| 反复读同一特征 | `MainActivity.kt:571-588` | `MainViewController.swift:556-581` |
| `0x05` 末帧 / `0x04` 有后续，载荷 1..19 | `MainActivity.kt:574`（`frame.size !in 2..20`、`0x04`/`0x05`）与 `554` | `MainViewController.swift:560-561`（`frame.count >= 2 … <= 20`、`0x04`/`0x05`） |
| 事务串行 | `MainActivity.kt:642/647/653`（队列 + `transactionActive`） | `MainViewController.swift:333-334`（字段）、`604/610/618`（方法） |
| 错误后从头重试（不续传） | `MainActivity.kt:616`（分片错误即 `completion` + `finishTransaction`）、`628-632` | `MainViewController.swift:605`（头部分片错误）、`590`（数据分片错误）、`618-623` |
| 不使用通知/CCCD | 全仓 grep `setCharacteristicNotification` / `onCharacteristicChanged` / `setNotifyValue` / `didUpdateNotificationState` 无匹配 | 同左 |

补充：Android 在连接后请求 MTU 517（`MainActivity.kt:486`）但仍按 ≤20 字节分片（`MainActivity.kt:691`），符合“不使用 ATT 长写”的要求。

Web 侧不自行分帧，只调用原生（`app.js:35-60`），与 `mobile/README.md:78` 描述一致。

### 2.3 特征上限 — 修复前不通过

修复前代码统一只校验 65535（下表“位置”为**当前修订**行号，内容为修复前代码）：

| 位置 | 修复前 | 协议要求 |
|------|--------|----------|
| `app.js:379` | `byteLength > 65535` | CONFIG 4096（`protocol/README.md:9`） |
| `MainActivity.kt:601` | `bytes.size > 65535`（对 CONFIG/WIFI/CONTROL 一律） | 4096 / 256 / 256（`protocol/README.md:9,10,12`） |
| `MainActivity.kt:578` | 读取累计 `> 65535` | CONFIG 4096 / STATUS 1024（`protocol/README.md:9,11`） |
| `MainViewController.swift:588` | 写入 `data.count <= 65535` | 同上 |
| `MainViewController.swift:567` | 读取累计 `snapshot.count <= 65535` | 同上 |
| `MainViewController.swift:143` | Wi-Fi JSON `<= 65535` | WIFI 256（`protocol/README.md:10`） |

`mobile/README.md:78` 已声明这些上限，但代码未实现，属文档与实现不一致（以协议为准 → 改代码）。

上限之外的安全项均已满足：

- SSID ≤32 UTF-8 字节：`app.js:425`；Android/iOS 原生仅转发（`MainActivity.kt:207-211`、`MainViewController.swift:141-149`），无独立放宽逻辑。
- 凭据不回显：状态渲染（`app.js:198-227`）不涉及凭据；`sendWifi` 只写不读。
- 不落盘/不进日志：全 `mobile/**` grep `localStorage|sessionStorage|indexedDB|SharedPreferences|UserDefaults|openFileOutput|NSLog|os_log|print(|Log.[dview]` 无匹配（仅 `MainActivity.kt:269/282/577` 的流写入，与持久化无关）。
- 密码提交后清空：`app.js:419`（输入框）、`app.js:430`（`payload.password = ''`）。

### 2.4 配置/状态对象 — 通过

| 检查 | 证据 |
|------|------|
| 配置对象字段与示例一致（`schemaVersion/deviceName/overTempC/ntcSupplyMv/outputs[id,mode,frequencyHz,minStartPercent,ppr]/groups[id,outputs,tachOutput,curve]`） | `app.js:26-31`（默认值）与 `app.js:375-377`（发送对象）；对照 `protocol/README.md:38-58` |
| 输出 ID 固定 `fan_a`/`fan_b`/`pump` | `app.js:12-14`；状态渲染 `app.js:203` |
| `schemaVersion: 1` 必须 | `app.js:184`（状态）、`app.js:406`（配置）、`app.js:379`（发送）；`MainActivity.kt:198/544/582/594`；`MainViewController.swift:131/489/526/573` |
| 故障串 | `app.js:16` 四个键与 `protocol/README.md:83` 完全一致；未知码原样展示（`app.js:216`） |
| `temperatureC` 可为 `null` | `app.js:200-201`（`null` → `—` + “温度不可用”） |
| `ota.{state,progressPercent,error,uploadToken}` | `app.js:186-193`、`app.js:219-226`；`MainActivity.kt:291` |
| 配置侧范围校验（2–16 节点、温度 −40..150 严格递增、占空比 0..100、频率 1..40000 Hz、PPR 1..16、启动占空比 0..100、组内频率一致、每个输出恰好属于一个组、`tachOutput` 必属本组） | `app.js:345-374`（逐项对应 `protocol/README.md:58`） |
| 名称 1..24 | `app.js:340`、`app.js:387`、`MainActivity.kt:215`、`MainViewController.swift:152`（单位问题见 §5） |

### 2.5 OTA 流程 — 通过

| 要求 | 证据 |
|------|------|
| 先发 `{"schemaVersion":1,"op":"ota.authorize"}` | `MainActivity.kt:225`；`MainViewController.swift:155`；由 `app.js:481` 触发 |
| 轮询状态取 `uploadToken` | `app.js:186-193`（状态回填）+ `app.js:461-467`（等待并带 20 s 超时） |
| `Authorization: Bearer <token>` | `MainActivity.kt:262`；`MainViewController.swift:214` |
| 明文 HTTP `POST /api/v1/ota` | `MainActivity.kt:255`（`http://$ipv4/api/v1/ota`）+ 清单放行明文 `AndroidManifest.xml:16`；`MainViewController.swift:205-208` |
| 文件 ≤1,966,080 字节 | `app.js:438`、`app.js:473`；`MainActivity.kt:251-252`（另限制 base64 长度 2621440，`MainActivity.kt:245`）；`MainViewController.swift:199-200` |
| 仅设备返回的 IPv4 且与当前 Wi-Fi 同子网 | 地址来源为设备状态 `app.js:472`；同子网判定 `MainActivity.kt:253`→`297-319`（要求 `TRANSPORT_WIFI`）；`MainViewController.swift:204`→`224-249`（仅 `en0`） |
| 无重定向 | `MainActivity.kt:260`（`instanceFollowRedirects = false`）；`MainViewController.swift:19-23`（`NoRedirectDelegate`）+ `192` |
| token 仅页面内存暂存 | `app.js:20`（内存字段）、`app.js:476/488/498`（授权开始/成功/失败均清空）、`app.js:151`（断连清空）；原生无持久化（§2.3 的持久化 grep） |
| iOS 仅放行本地明文 | `Info.plist:16-17`（`NSAllowsLocalNetworking`，未开 `NSAllowsArbitraryLoads`） |

### 2.6 轮询与桌面预览 — 通过

- 状态轮询 1500 ms：`app.js:180`；防重入：`app.js:173`；断连即停：`app.js:146-148`（对照 `protocol/README.md:11`“手机应轮询读取”）。
- 桌面预览不伪造设备：`app.js:561-565`（提示条）、`app.js:566`（初始 `renderStatus(null)`）、`index.html:38`（空态文案）；无任何模拟数据源。

### 2.7 验证记录（本次实际执行）

| 验证 | 命令/方式 | 结果 |
|------|-----------|------|
| JS 语法 | `node --check mobile/web/app.js`（node v22.23.2） | 通过 |
| Swift 语法 | `swiftc -parse MainViewController.swift`（Swift 6.2.4 for Windows） | 通过（仅语法解析；反向对照：故意破损文件返回 exit 1，证明该检查有效） |
| Android 构建（就地） | `gradle -p mobile/android :app:assembleDebug`（Gradle 8.14 + JDK 17 + SDK 35） | **失败**：AGP 拒绝非 ASCII 项目路径（工作目录含“温控”），提示 `android.overridePathCheck=true`；非代码缺陷 |
| Android 构建（ASCII 临时副本，含本次修改） | 复制 `mobile/android`、`mobile/web` 到 `%TEMP%\thermo-audit-2\` 后 `:app:assembleDebug` | **BUILD SUCCESSFUL**（33 tasks，1 m 9 s；`compileDebugKotlin` 通过，仅有既存 API 弃用告警） |
| 资源打包 | `tar -tf app-debug.apk`（862,510 B） | 含 `assets/index.html`、`assets/app.js`、`assets/styles.css`，确认 `app/build.gradle.kts:26` 的 `srcDir("../../web")` 生效 |
| DOM id 交叉核对 | 脚本比对 `index.html` 的 54 个 id 与 `app.js` 的 41 处 `getElementById` | 无缺失、无重复（避免运行期 `null` 崩溃） |

## 3. 本次修复（最小改动）

| 文件:行号 | 原问题 | 影响 | 修复 |
|-----------|--------|------|------|
| `mobile/web/app.js:379` | 保存配置仅按 65535 字节拦截 | 超过 CONFIG 4096 上限的配置仍会发出，设备必须整帧拒绝，用户只看到模糊的写入失败 | 改为按 CONFIG 特征上限 4096 拦截，错误文案点明上限 |
| `mobile/android/.../MainActivity.kt:633-640`（新增 `jsonLimit`） | CONFIG/WIFI/CONTROL/STATUS 无特征上限概念 | 同上；STATUS 读取上限 1024 缺失时，异常设备可持续发 `0x04` 帧被无限拼接 | 新增按 UUID 返回上限的函数（CONFIG 4096、WIFI 256、CONTROL 256、STATUS 1024） |
| `MainActivity.kt:601-602` | 写入统一 `<=65535` | WIFI/CONTROL 超限仍会发出 | 改为 `jsonLimit(uuid)` |
| `MainActivity.kt:578` | 读取累计统一 `<=65535` | STATUS/CONFIG 超限读取不被拦截 | 改为 `jsonLimit(uuid)` |
| `mobile/ios/.../MainViewController.swift:531-538`（新增 `jsonLimit`） | 同上 | 同上 | 同上 |
| `MainViewController.swift:587-588` | 写入统一 `<=65535` | 同上 | 改为 `jsonLimit(for: uuid)` |
| `MainViewController.swift:566-570` | 读取累计统一 `<=65535` | 同上 | 改为 `jsonLimit(for: uuid)` |
| `MainViewController.swift:143-144` | Wi-Fi 凭据 JSON 按 65535 放行 | 与协议 WIFI 256 不符 | 改为 256，并修正文案 |
| `mobile/README.md:64` | 称 `thermoBridge.protocol` 为“四个协议 UUID” | 与实际 5 个键不符，误导原生/固件对接 | 改为“五个协议 UUID（服务 + 四个特征）” |
| `mobile/README.md:26`、`:29`、`:87` | 一处写“Gradle 8.9”，另一处验证记录为 8.14；构建命令在本工作区（中文路径）必然失败 | 按文档操作会直接构建失败且原因不明 | 统一为“Gradle 8.9 或更高（已验证 8.14）”，补充“AGP 拒绝非 ASCII 项目路径，需复制到 ASCII 路径或设 `android.overridePathCheck=true`”，并更新验证边界 |

未改动的相邻实现（刻意保持最小改动）：`app.js:42` 的原生请求超时表、Android 10 s / iOS 15 s GATT 超时策略、`app.js:521` 扫描 12 s 自动停止，均不与协议冲突。

## 4. 未验证项（无真机/无宿主环境）

1. **真机 BLE 互通**（Android/iOS ↔ ESP32-C3）：配对触发加密、`0x03` 快照、分片读写、10 s 超时断链——均未在真机验证。
2. **iOS 构建与运行**：本机为 Windows，无 Xcode/iOS SDK；仅通过 `swiftc -parse` 语法级检查，**未做类型检查、未链接、未构建**。iOS 上 ATS 对私有 IPv4 明文 HTTP 的实际放行、本地网络授权弹窗、`WKWebView` 消息体上限均未实测。
3. **Android 真机 OTA**：`usesCleartextTraffic`、同子网判定、400/401/404/405/409/413/500 分支未与设备联调（固件侧 409 结构上不可达，见 §6.6）。
4. **大载荷桥接**：WebView 侧把固件转 base64（约 2.6 MB 字符串）经 `AndroidBridge.invoke` / `webkit.messageHandlers.thermo` 传给原生（`app.js:485-487`、`app.js:453-459`）。静态看无协议问题，但 Android WebView JS 桥与 iOS `WKScriptMessage` 的大消息行为需真机确认；若失败需改为分块传输（属实现方案，不改协议）。
5. **UI 交互**：无浏览器自动化，未做桌面/手机端可用性验证。

## 5. 给 lead 的建议（含协议自身问题）

1. **rename 命令定义（已由 lead 定稿）**：`protocol/README.md:14-27` 已补“控制对象”小节；手机端结构与之一致，核对结论见 §6.3。
2. **名称长度单位（已由 lead 定稿，手机端已对齐）**：`protocol/README.md:25`/`:60` 现规定按 **Unicode 字符数 1..24**、UTF-8 编码后 ≤96 字节；手机端三端已按此实现并逐例验证，见 §6.2（此前 `:23` 的“UTF-8 字符”措辞已由 lead 修正）。
3. **OTA 响应约定（已由 lead 定稿，手机端已对齐）**：`protocol/README.md:89-105` 已给出状态码表（含 409）与令牌核销规则；手机端判定与提示逐码对齐，见 §6.4 与 §6.6。
4. **构建文档与工作区路径**：`mobile/README.md:29` 的命令在本工作区（路径含“温控”）会被 AGP 拒绝；本次已按“复制到 ASCII 路径”的方式验证通过（见 §2.7），并已在文档中注明。
5. **无遗留风险项**：`mobile/android/.gradle/` 为本地构建缓存，已被 `.gitignore:19` 忽略，无需处理；本次审计未在工作区留下构建产物（就地构建在插件阶段即失败，未生成 `build/`）。

## 6. task-6 后续对齐（协议定稿：名称按字符计、CONTROL 结构、OTA 状态码）

### 6.1 变更清单（最小改动）

| 文件:行号 | 变更 | 依据 |
|-----------|------|------|
| `app.js:105-112` | 新增 `deviceNameError(name)`：字符数 ≤24、UTF-8 ≤96 字节、禁止控制字符（C0/DEL/C1） | `protocol/README.md:60` |
| `app.js:338-340` | `collectConfig` 的 `deviceName` 改调共用校验（原按 24 字节） | 同上 |
| `app.js:385-387` | `renameDevice` 改调共用校验（原按 24 字节） | 同上 |
| `index.html:57` | 设备名称输入框 `maxlength` 24 → 48 | HTML `maxlength` 以 UTF-16 单元计；24 个码位最多占 48 单元，否则含增补字符（如 emoji）的合法名称会被输入框提前截断 |
| `MainActivity.kt:331-338` | 新增 `deviceNameError`：`codePointCount` ≤24、`toByteArray(UTF_8)` ≤96、`Char.code` 判控制字符 | `protocol/README.md:60` |
| `MainActivity.kt:196-206` | `saveConfig` 路径同样校验 `config.deviceName`（原来不校验，可绕过名称规则） | 同上 |
| `MainActivity.kt:213-223` | `rename` 改调 `deviceNameError` | 同上 |
| `MainActivity.kt:340-349` | 新增 `otaErrorMessage`：400/404/405/**409**/413/500/兜底（409 于 §6.6 补入） | `protocol/README.md:89-105` |
| `MainActivity.kt:288` | 非 2xx 分支改用 `otaErrorMessage`（401 与实现兼容的 403 仍在 `:287` 映射为重新授权） | 同上 |
| `MainViewController.swift:170-177` | 新增 `deviceNameError`：`unicodeScalars.count` ≤24、`utf8.count` ≤96、`Unicode.Scalar.value` 判控制字符 | `protocol/README.md:60` |
| `MainViewController.swift:129-140` | `saveConfig` 路径同样校验 `deviceName` | 同上 |
| `MainViewController.swift:150-153` | `rename` 改调 `deviceNameError` | 同上 |
| `MainViewController.swift:179-190` | 新增 `otaErrorMessage`：400/404/405/**409**/413/500/兜底（409 于 §6.6 补入） | `protocol/README.md:89-105` |
| `MainViewController.swift:225` | 非 2xx 分支改用 `otaErrorMessage`（401 与实现兼容的 403 仍在 `:223` 映射为重新授权） | 同上 |
| `app.js:499-505` | 上传失败分类：新增 409“设备正在接收固件”提示；并修正授权正则未匹配原生标记 `OTA_AUTH_REQUIRED` 的缺陷（§6.6） | `protocol/README.md:98` |

### 6.2 名称规则三端一致性（执行实证）

“Unicode 字符”实现为 **Unicode 码位（code point）**，三端用各自语言的原生计数：JS `Array.from(name).length`、Kotlin `name.codePointCount(0, name.length)`、Swift `name.unicodeScalars.count`（对 BMP 内的中日韩/ASCII 与“字符数”完全等价，且三端判定必然一致）。
方法：从真实源文件中原样抽出各自的校验函数，在三个运行时里执行同一组用例（`app.js:105-112` → node；`MainActivity.kt:331-338` → 缓存中的 Kotlin 2.0.21 编译器编译后运行；`MainViewController.swift:170-177` → swiftc 6.2.4 编译后运行）：

| 输入 | 码位 / UTF-8 字节 | web | Android | iOS | 三端一致 |
|------|------------------|-----|---------|-----|----------|
| 24 个汉字 | 24 / 72 | 通过 | 通过 | 通过 | ✅ |
| 25 个汉字 | 25 / 75 | 拒绝：最多 24 个 Unicode 字符 | 同 | 同 | ✅ |
| 24 个 ASCII | 24 / 24 | 通过 | 通过 | 通过 | ✅ |
| 空名 | 0 / 0 | 拒绝：不能为空 | 同 | 同 | ✅ |
| 1 个汉字 | 1 / 3 | 通过 | 通过 | 通过 | ✅ |
| 24 个 emoji（U+1F600） | 24 / 96 | 通过（正好 96 字节） | 通过 | 通过 | ✅ |
| 25 个 emoji | 25 / 100 | 拒绝：字符数 | 同 | 同 | ✅ |
| 含换行 / TAB / DEL | — | 拒绝：不能包含控制字符 | 同 | 同 | ✅ |

说明：按码位计数时，24 个码位最多 4×24 = 96 字节，因此 `>96 字节` 分支在当前定义下不可达，仅作为协议字节上限的兜底（若将来把“字符”解释为字素簇则需要它）；该分支仍按协议保留。

### 6.3 CONTROL 结构核对（`protocol/README.md:14-27`）

| 命令 | 实现位置 | 序列化结果（运行时实测） |
|------|----------|--------------------------|
| rename | `MainActivity.kt:218`（org.json） | `{"op":"rename","schemaVersion":1,"name":"温控器"}` |
| rename | `MainViewController.swift:153`（JSONSerialization） | `{"name":"温控器","schemaVersion":1,"op":"rename"}` |
| ota.authorize | `MainActivity.kt:225` | `{"op":"ota.authorize","schemaVersion":1}` |
| ota.authorize | `MainViewController.swift:155` | `{"op":"ota.authorize","schemaVersion":1}` |

- 字段名大小写与取值逐项一致：仅 `schemaVersion`(数 1)、`op`("rename"/"ota.authorize")、`name`(串)；**无多余字段**（协议 `:16` 禁止未知字段，`rename` 用 `trim()` 后的名称，见 `MainActivity.kt:214`、`MainViewController.swift:151`）。
- Web 侧不自行构造 CONTROL JSON：`app.js:389`/`app.js:481` 只把 `{name}` / 空对象经桥接交给原生（桥接映射 `app.js:556-557`）。
- 键顺序由各平台 JSON 库决定（Android 按插入序、iOS 不保证），**JSON 对象本身无序**，故与协议示例的书写顺序不同不影响解析；协议 `protocol/README.md:23` 已明确“字段顺序不敏感，两端按字段名解析，不能按原始字节逐字比较”，手机端实现与之一致。

### 6.4 OTA 状态码对齐（`protocol/README.md:89-105`）

| 状态码 | 协议含义 | 手机端判定与提示 |
|-------:|----------|------------------|
| 200 | 写入并切换成功 | 视为成功（`code in 200..299`），提示“固件已上传…”（`MainActivity.kt:289-293`、`MainViewController.swift:226-230`） |
| 400 | 格式/镜像无效 | `MainActivity.kt:342` / `MainViewController.swift:182` |
| 401 | 令牌缺失/过期/已用/不符 | `MainActivity.kt:287` / `MainViewController.swift:224` → 返回标记 `OTA_AUTH_REQUIRED`；web 在 `app.js:500` 的授权正则（已含该标记，见 §6.6）匹配后在 `app.js:503` 显示“请重新申请授权后上传” |
| 403 | **协议未定义；实现兼容**（按 401 同义处理） | 与 401 同样映射为重新授权（`MainActivity.kt:287`、`MainViewController.swift:224`）；保留仅为兼容可能返回 403 的旧固件/代理，协议新增分支时以协议为准 |
| 404 | 非 `POST /api/v1/ota` | `MainActivity.kt:343` / `MainViewController.swift:183` |
| 405 | 方法不是 POST | `MainActivity.kt:344` / `MainViewController.swift:184` |
| 409 | 已有 OTA 上传会话进行中 | `MainActivity.kt:345` / `MainViewController.swift:185`；web 在 `app.js:501-505` 分类为“设备正在接收固件（HTTP 409），请稍后重试”，**不误判为授权失效** |
| 413 | 超过 1,966,080 字节 | `MainActivity.kt:346` / `MainViewController.swift:186`；本地预检另见 `app.js:438`、`app.js:473`、`MainActivity.kt:251-252`、`MainViewController.swift:200` |
| 500 | 写入或切槽失败 | `MainActivity.kt:347` / `MainViewController.swift:187` |
| 其他 | — | 兜底“设备拒绝固件上传（HTTP xxx）”（`MainActivity.kt:348` / `MainViewController.swift:188`） |

- 响应体可为空：两端先判状态码，body 解析失败即忽略（`MainActivity.kt:289`、`MainViewController.swift:227-228`），符合 `protocol/README.md:89`。
- 无 TLS、无重定向：`MainActivity.kt:255`+`:260`、`MainViewController.swift:205-208`+`:216`（沿用 §2.5 结论）。

### 6.5 task-6 验证记录

| 验证 | 方式 | 结果 |
|------|------|------|
| JS 语法 | `node --check mobile/web/app.js`（node v22.23.2） | 通过（exit 0） |
| Swift 语法 | `swiftc -parse MainViewController.swift`（6.2.4） | 通过（exit 0） |
| Android 编译 | ASCII 临时副本 `:app:assembleDebug`（Gradle 8.14 + JDK 17 + SDK 35） | `BUILD SUCCESSFUL`（`compileDebugKotlin` 通过） |
| 名称规则执行 | 三端抽出函数直接运行（node / swiftc / Kotlin 2.0.21 编译器） | 三端 8 类输入判定与中文提示完全一致（§6.2） |
| CONTROL 序列化 | org.json（Android 表达式原样）与 JSONSerialization（iOS） | 字段名/取值一致，仅键顺序不同（§6.3） |
| 报告行号基准 | §2–§5 中所有 `app.js`/`MainActivity.kt`/`MainViewController.swift` 行号已重定位到当前修订 | 抽样复核 34 处 `app.js` 与 24 处原生引用，均指向预期语句 |

### 6.6 task-14 收尾（409 冲突提示与审计表更正）

| 文件:行号 | 变更 | 依据 |
|-----------|------|------|
| `MainActivity.kt:345` | `otaErrorMessage` 新增 409 分支：“设备正在接收固件，请稍后重试（HTTP 409）。” | `protocol/README.md:98` |
| `MainViewController.swift:185` | 同上（`case 409`），风格与 400/404/405/413/500 一致 | `protocol/README.md:98` |
| `app.js:500` | 授权正则补入原生标记 `OTA_AUTH_REQUIRED`（与既有的 401 / 403 / 授权 / token 关键词并入同一条正则）——**修正二轮验证发现的既有缺陷**：原生 401/403 返回的是标记 `OTA_AUTH_REQUIRED`（`MainActivity.kt:287`、`MainViewController.swift:224`），旧正则只匹配 401 / 403 / 授权 / token，因此该标记落入 RAW 分支，页面会把内部标记直接显示给用户，而不是“请重新申请授权” | 回归修复（协议 `:95` 的 401 语义） |
| `app.js:499-505` | 上传失败分类新增 busy 分支（匹配 409、正在接收、稍后重试），与授权失效分支并列，提示“设备正在接收固件（HTTP 409），请稍后重试。” | `protocol/README.md:98` |
| §6.4 状态码表 | 补 409 行；403 改标为“协议未定义；实现兼容（按 401 同义处理）”；413/500/兜底行号随 409 插入更正 | `protocol/README.md:89-105` |
| §2.2 分帧表 | 末片写响应语义同步为“JSON 已通过语法与取值校验并被设备接受，应用/持久化随后毫秒级完成” | `protocol/README.md:33` |
| §6.3 | 字段顺序不敏感改为“协议已明确”，不再作为建议项 | `protocol/README.md:23` |

说明：

- 409 的**消息源是原生层**（与 400/404/405/413/500 同一函数）；web 的 busy 分类位于页面显示路径，作用是保证 409 被渲染为明确的“正在接收固件”提示、且**不被授权正则误判成需要重新授权**；若某通道只回传裸码（如 `HTTP 409`）同样能正确提示。
- 依 `protocol/README.md:105`，固件 HTTP 服务串行处理，409 分支在固件侧结构上不可达；本次仅为完整性对齐，**未改协议**，也**未新增本地“忙”预判**（`ota.state` 取值未在协议中枚举，客户端预判可能误封 OTA 按钮）。
- **本次由执行测试发现并修复的既有缺陷**（非 409 引入）：二轮核对时把 `app.js` 的两条分类正则原样抽出、对原生真实返回值逐一执行，发现 401/403 的标记 `OTA_AUTH_REQUIRED` 不匹配旧正则 `/授权|token|401|403/i`，会走 `RAW` 分支把内部标记直接显示给用户（此前 §6.4 只做了静态推断，结论有误，已更正）。修复后实测分类：

  | 原生/通道返回 | 修复前 | 修复后 |
  |---|---|---|
  | `OTA_AUTH_REQUIRED`（401/403） | RAW（页面显示内部标记） | AUTH → “请重新申请授权后上传” |
  | `设备拒绝固件上传（HTTP 403）。` | AUTH | AUTH |
  | `设备正在接收固件，请稍后重试（HTTP 409）。`（原生文案） | RAW | BUSY → “设备正在接收固件（HTTP 409），请稍后重试。” |
  | `HTTP 409`（裸码） | RAW | BUSY |
  | 400 / 404 / 413 / 500 文案 | RAW | RAW（直接显示原生中文提示，符合预期） |

- 可选后续（本次未改，待 lead 决定）：`protocol/README.md:104-105` 规定失败的上传不消耗令牌，而 web 在上传失败时清空页面内 token（`app.js:498`），下次点击会多走一次 `ota.authorize`；若要省掉这次多余授权，可只在授权类失败时清空。另 `app.js:401` 的保存提示为“配置已由设备校验并保存”，按 `protocol/README.md:33` 更准确的表述是“已被设备接受，正在应用”。
- 验证（task-14）：`node --check mobile/web/app.js` → exit 0；`swiftc -parse MainViewController.swift` → exit 0；Android ASCII 临时副本 `:app:assembleDebug`（Gradle 8.14 + JDK 17 + SDK 35）→ `BUILD SUCCESSFUL`（确认 409 分支的 Kotlin 改动可编译）；上表的分类测试用从 `app.js` 原样抽出的正则执行。

