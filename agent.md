# agent.md

本文件记录每轮交办的改动范围、结论与验证结果，供下一位 agent 接续。最新记录写在最上面。

## 2026-12-15 Rev M 双路风扇硬件适配（main）

### 范围

- 基于用户仓库提交 `c8d041b592f79fb82744179f93606664e1a789a4` 应用 Rev M 适配补丁。
- Rev M 使用独立 GPIO 映射，与旧板固件不兼容。先推送到 `revm-hardware`，再按用户要求快进合并到 `main`。当前 `main` 提交为 `eb7b4011aa7803e4ab516632cb8e1bf72c3a80ef`，`update/manifest.json` 和 `update/release.json` 未改，没有发布 Rev M OTA 包。

### 改动

- 固件与 `thermal-core` 支持 A、B 两路独立供电 PWM；更新转速计数基线和异常高转速过滤。
- 同步适配 Web 控制界面、Android 包名与硬件预览，以及对应测试。

### 验证

- Web 与移动端桥接测试 72 项通过。
- `thermal-core` 主机测试通过；ESP32-C3 `radio` release 构建通过。
- JS 语法检查通过；Android APK `:app:assembleDebug` 构建通过，包名 `com.thermocontrol.mobile.revm`、版本 `1.1.15-revm`，APK 内 `app.js` 与 `index.html` 和源码哈希一致。
- 未进行实板下载、蓝牙、风扇负载或温升验收。

### 成本核对

- Rev L BOM 为 36 种、93 件；Rev M 为 38 种、105 件。
- 按当前小批量料价，除 J1 输入端子替换外，其余 BOM 变更净增约 US$0.79。旧 WAGO C3819425 当前无可用单价，Rev M 总差额需以同口径采购报价复核。
- 单板 BOM 消耗估值不包含 PCB、贴片和运费，不作为 JLC 正式报价。

## 2026-12-13 设备重启/定时重启 + 固件下载恢复（固件 1.1.10 / APK 1.1.15 / HTML 修订 18）

### 范围

- 设备重启必须由固件执行，因此本轮同时发布 **固件 1.1.10**、**APK 1.1.15（versionCode 16）**、**HTML 修订 18（minApk 16）**。HTML r18 依赖新 APK 的 `systemApiVersion()`；旧 APK 收不到 r18（minApk 16），旧固件会隐藏/禁用定时重启并提示升级。
- 涉及：`firmware/thermal-core`（CONTROL 协议与测试）、`firmware/thermal-controller`（store/main/radio）、`mobile/web`、`mobile/android`（MainActivity/OnlineUpdates）、`protocol/README.md`、测试与文档。

### 本轮改动

1. **设置页新增「设备重启」**
   - 立即重启：二次确认（5 秒内再次点击才下发），固件先回 ACK、结束并落盘运行记录，再软复位；OTA 或临时风扇控制期间拒绝。
   - 定时重启：可选每天/每周、星期（每周时）与 HH:MM；显示“已启用：每天 03:30；设备约 N 小时后重启”。
2. **定时重启的设备端实现（固件 1.1.10）**
   - 新增 CONTROL `system.reboot`、`reboot.schedule`；`reboot.schedule` 字段 `enabled/mode(daily|weekly)/weekday/hour/minute/delaySeconds`，严格校验。
   - 设备没有 RTC/联网对时：App 保存时用手机本地时间算出 `delaySeconds`（距下一次的秒数），固件只按倒计时执行。到点后先落盘下一周期（每天 86400 / 每周 604800 秒）再复位，连续运行期间自动顺延；App 每次连接会静默校准一次（偏差 >5 分钟才写 flash）。
   - 定时重启设置保存在 `storage` 分区原热点双槽记录中，body 版本 2（旧的一字节热点记录仍可读）；到点若正在 OTA 或临时风扇控制，顺延一分钟后重试。
   - `STATUS.reboot {enabled,mode,weekday,hour,minute,nextInSeconds}` 供 App 展示；旧固件没有该字段。
3. **修复“更新 App 后已下载固件无法继续上传/重新下载”**
   - 页面启动/连接后只要在线固件记录为 `downloaded=true`，自动把该镜像填回「固件」文件组件（显示版本、大小），可直接点「上传固件」；不再只显示“已下载”却无处上传。
   - 在线区新增「重新下载」按钮；原生 `downloadUpdate` 增加 `force` 参数，跳过“已缓存直接返回”，真正重新下载并校验。
   - 上传完成后清空文件组件；本地 `.bin` 仍可覆盖在线来源。

### 版本与发布（本地已生成，待推送）

- 固件：1.1.10 / revision 0，`update/firmware-1.1.10.bin`，1,054,528 字节，sha256 `47614ca505f9fef8c2491d30304f1914e97179f035cc1b8ce33a2f89f5fc1ce0`。
- APK：1.1.15 / versionCode 16（内置页面修订 18），`update/app-1.1.15.apk`，1,386,267 字节，sha256 `4cdbbe0dc8fc0cb3e14890182974ffcfaeca947f173d17b4ce55f48fe106b332`；Debug 证书与 1.1.14 相同，可覆盖安装。
- HTML：1.1.15 / 修订 18 / minApk 16，`update/web-r18.zip`，258,283 字节，sha256 `17c3191f62856bdf25a0c9f7643d32a44dcd9479cc9988915f255a504ca354a3`。
- `update/release.json` sequence 7，`update/manifest.json` 已重签并用发布公钥校验：APK/HTML/固件哈希与大小一致，签名有效。**已推送到 GitHub**：`main` 提交 `a3450b7`；推送后回读 raw：manifest 为 sequence 7 且签名有效，`app-1.1.15.apk`（1,386,267 字节）、`web-r18.zip`（258,283 字节）与 `firmware-1.1.10.bin`（1,054,528 字节）的 sha256 均与本地一致。

### 验证

- Web：`node --test scripts/test-mobile-ble-bridge.cjs scripts/test-thermal-tools.cjs scripts/test-mobile-updates.cjs` **73 项全部通过**（新增：已下载固件自动填回组件、重新下载 `force:true`、定时重启参数与延迟计算、立即重启二次确认、断开后状态复位）。
- 固件：`cargo test -p thermal-core` 全部通过（新增 `system.reboot` / `reboot.schedule` 合法与非法用例）；`cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf --features radio` 成功；`espflash save-image` 产出 1,054,528 字节镜像，镜像头版本为 1.1.10。
- Android：`:app:assembleDebug` 成功，APK 版本 1.1.15 / versionCode 16，签名证书不变；APK 内 `assets/app.js`、`assets/index.html` 与 `mobile/web` 哈希一致。
- 预览：设置页「设备重启」面板显示已连接、定时每天 03:30、约 2 小时后重启；「固件」组件显示 1.1.10 已下载并可上传。

### 真机待验证 / 已知边界

- 定时重启依赖 App 下发倒计时：设备长时间断电/离线后，下一次触发会按上次剩余或一个完整周期起算，需打开 App 自动校准；没有 RTC 无法在完全离线时保持绝对墙钟。
- 定时/立即重启前的运行记录落盘与重启后记录检查点是否完整。
- OTA 进行中定时重启顺延、临时风扇控制期间拒绝/顺延。
- 旧固件（<1.1.10）需先通过固件更新升级，才能使用设置页定时重启；旧 APK 收不到 HTML r18。
- 下一轮构建 APK 时 `webRevision` 默认值改为 18；下一固件版本从 1.1.10 起。

## 2026-12-13 设备热点移入固件升级页 + 一键连接 Wi-Fi + 固件组件（APK 1.1.14 / HTML 修订 17）

### 范围

- 本轮需要 Android 原生改动（自动连接设备热点必须调用系统 Wi-Fi API），因此**发布新 APK 1.1.14（versionCode 15）**，同时发布 HTML 修订 17（`minApk 15`）。固件保持 1.1.9 / revision 0 不变。
- 修改：`mobile/web/*`、`mobile/android`（MainActivity、Manifest、build.gradle.kts、新增 HotspotWifi.kt）、测试、文档。
- iOS 不涉及自动连接实现：iOS 仍显示手动连接信息，隐藏一键连接按钮。

### 本轮改动

1. **设备热点开关移入固件升级页**
   - 设置首页删除设备热点卡片；「设置 → 固件升级」页顶部新增完整的「设备热点」面板（开关、状态、说明、热点 Wi-Fi、手动连接信息）。
   - 设置页介绍文案不再提设备热点；空闲自动关闭说明改为“可在此页重新开启”。
2. **设备热点 Wi-Fi 一键连接**
   - 热点面板新增「设备热点 Wi-Fi」行：显示设备 SSID、连接状态和「连接热点」按钮；点一下即自动加入设备热点，不需要用户搜索或输入密码。
   - Android 10+：`WifiNetworkSpecifier` + `ConnectivityManager.requestNetwork`（系统弹窗确认，连接保持到离开固件升级页、热点丢失或 App 退出）；Android 8/9：旧 `WifiManager.addNetwork/enableNetwork` 路径。App 不绑定进程默认网络，热点 Wi-Fi 网络只用于 Wi-Fi OTA 的 `Network.openConnection`。
   - 新增 `wifiApiVersion() === 1` 能力位与桥接动作 `connectHotspot` / `disconnectHotspot` / `hotspotWifiState` / `openWifiSettings`；Android 13+ 前置请求 `NEARBY_WIFI_DEVICES`，Manifest 增加 Wi-Fi 状态/连接权限。自动连接失败时保留「打开系统 Wi-Fi 设置」按钮和手动名称/密码。
   - 离开固件升级页、关闭热点或蓝牙断开时释放 App 申请的热点网络，避免手机停留在无外网的设备 Wi-Fi；`hotspotWifi` 事件在网络丢失时把界面恢复为“未连接”。
3. **「本地固件」改为「固件」**
   - 固件页标题改为「固件」，不再出现“本地固件”文案。
4. **下载的在线固件进入「固件」文件组件**
   - 在线固件下载完成后自动填入「固件」文件组件（显示“固件 x.y.z（在线已下载）”与大小），用户直接点「上传固件」即可继续；上传使用原生的已下载固件动作。
   - 删除在线区单独的「上传已下载固件」按钮；上传完成后清空组件，重新选择本地 `.bin` 会覆盖为本地来源。下载失败/版本失效时自动清除在线来源，避免误传旧镜像。
5. **其它**
   - 固件页「上传固件」按钮统一为一个入口；在线固件区说明改为“下载完成后会出现在下方「固件」中”。

### 版本与发布

- APK：1.1.14 / versionCode 15（内置页面修订 17，`webRevision` 默认值 14 → 17）；`update/app-1.1.14.apk`，大小 1,377,795 字节，sha256 `d40be2c34c7e8b2f5ddaaaee177dfd7a018ef8ab0ecfd8972b2ef7c79556632c`；Debug 签名证书与已装 1.1.13 相同（CN=Android Debug，sha256 `d7bcb7c3…80fce9`），可直接覆盖安装。
- HTML：1.1.14 / 修订 17 / minApk 15，`update/web-r17.zip`，255,038 字节，sha256 `6775fe8e63014dd2423312b1c38b7fbf0ff980748572625afc681704ccd683fd`；已回读校验回读压缩包与源码一致。
- `update/release.json` sequence 6，`update/manifest.json` 已重签并用发布公钥校验签名；APK/HTML/固件哈希与大小全部一致。**已推送到 GitHub**：`main` 提交 `d15ca33`；推送后回读 raw：manifest 为 sequence 6 且签名有效，`app-1.1.14.apk`（1,377,795 字节）与 `web-r17.zip`（255,038 字节）的 sha256 与本地一致。

### 验证

- `node --test scripts/test-mobile-ble-bridge.cjs scripts/test-thermal-tools.cjs scripts/test-mobile-updates.cjs`：**71 项全部通过**。新增：热点面板位置/文案结构、设备热点 SSID 与一键连接、连接成功/断开事件恢复、在线固件下载后自动填入「固件」组件、上传走 `uploadDownloadedFirmware`、上传后清空组件。
- `node --check mobile/web/app.js` 通过；Gradle `:app:assembleDebug` 构建成功，APK 版本/签名正确，APK 内 `assets/app.js`、`assets/index.html`、`assets/curve-editor.js` 与 `mobile/web` 源码哈希一致。
- Edge headless 预览：设备热点面板、SSID/连接状态/连接按钮、已下载在线固件进入「固件」组件、「上传固件」按钮可用；`firmware info` 截图见 `shots/firmware-ota-hotspot.png`、`firmware-ota-hotspot-connected.png`、`firmware-ota-firmware-picker.png`（临时目录，不入库）。

### 真机待验证

- Android 10+ 系统 Wi-Fi 连接弹窗与实际加入热点；Wi-Fi OTA 上传能否在 `requestNetwork` 得到的 app 专属网络上找到同网段网络（`ConnectivityManager.allNetworks`）。
- Android 8/9 旧 `addNetwork` 路径；Android 13+ `NEARBY_WIFI_DEVICES` 授权。
- 离开固件升级页后热点网络释放、热点自动关闭后的状态恢复。
- 在线固件下载 → 文件组件 → 上传整条链路，以及上传中取消/失败后的组件状态。

## 2026-12-12 手机端 Web 第二轮修复（HTML 修订 16）

### 范围与发布约束

- 只改 `mobile/web/` 以及测试、文档；`mobile/android`、`mobile/ios`、固件均未改。
- **不涉及 APK 变动，不需要编译/发布新 APK**；APK 保持 1.1.13（versionCode 14、内置页面修订 14）。
- 手机端通过 HTML 更新拿到本轮修复：页面修订 15 → 16，`minApk` 仍为 14，APK 发布条目不变。
- 下一轮构建 APK 时才需要把 `build.gradle.kts` 的 `webRevision` 默认值改为 16。

### 本轮修复

1. **横滑时底部导航「不跟手」且滑到一半会消失**
   - 原因：跟手滑动时目标页被绝对定位并横向平移，两页的横向溢出把移动端布局视口撑大（`innerWidth` 从 412 变成 626/761），`position:fixed` 的底栏按撑大的布局视口定位，被顶到可见区域外。
   - 修复：拖动期间给 `main` 加 `overflow-x: clip` 裁掉横向溢出；实测拖动全程 `innerWidth` 保持 412，底栏不再消失。
   - 激活态跟手：按拖动进度在「当前页 → 目标页」之间插值标签背景与文字色（`styleTabProgress`），松手补完时激活态先转向目标页、回弹时回到原页；取消/重绘时清理临时内联样式。
2. **「?」说明弹窗内容排布太乱**
   - 说明文本改为「字符串或逐行数组」：数组每项渲染成一行（`·` 开头、悬挂缩进）；接线、频率、PPR、特殊接线等长说明都拆成逐行要点。
3. **负载接线补充「特殊接线」**
   - 新增第 4 个接线方式「特殊接线」，右侧再选：只接 PWM / PWM + 测速 / 两口并用。
   - 映射：只接 PWM → `independent_pwm`；PWM + 测速 → `four_wire`；两口并用按负载控制方式：无 PWM → 两个口 `two_wire`、有 PWM → 控制口 `independent_pwm`、有 PWM + 测速 → 控制口 `four_wire`。
   - 两口并用：选择并联接口（风扇 A + 风扇 B / 风扇 A + 水泵 / 风扇 B + 水泵）与负载控制方式（无 PWM / 有 PWM / 有 PWM + 测速）。保存时自动把两个口设为相同频率、合并到同一组（沿用主接口原组曲线，空出的旧组删除），测速口作为组 `tachOutput`；无 PWM 的负载只允许 A+B（水泵页不提供“无 PWM”选项）；供电口页面只读显示“由 X 的设置控制”，避免两个页面互相翻转角色。
   - 特殊接线与满速转速记录写在手机本机的接口指纹里（原有字符串指纹扩展第 5、6 项，原生只做字符串存取，不涉及 APK 改动）；旧 4 项指纹仍兼容。
4. **满速转速填空 + 检测 + 占空比↔转速换算**
   - 每个接口新增「满速转速（RPM）」输入（所有接线都可手填铭牌值），带测速的接线可点「检测转速」自动填入；数值存在手机本机（按设备 + 接口），不写入设备配置。
   - 检测：风扇 A/B 的三线/四线走固件 `fan.selfTest`（满速 10 秒，取 `temporaryFan.maxRpm`）；水泵（或无法自检的口）临时把该组曲线写成 `[[0,100],[90,100]]` 读取 `STATUS.outputs.*.rpm` 最高值，随后必须恢复原曲线——恢复会回读校验并重试，失败时醒目提示“立即重新连接设备并检查调速曲线”。
   - 换算显示：设备页在无实测转速时显示 `≈` 预计转速（占空比 × 满速值）；调速曲线编辑器在组内有满速记录时显示右侧 RPM 轴、节点列表附 `≈ 转速`，并提示“右侧为按满速 X RPM 换算”。
   - 检测期间禁止保存配置等其他写操作；设备有故障时拒绝检测。

### 验证

- `node --test scripts/test-mobile-ble-bridge.cjs scripts/test-thermal-tools.cjs scripts/test-mobile-updates.cjs`：**68 项全部通过**（新增：导航高亮跟手/回弹、特殊接线映射与两口并用保存、无 PWM 限制、供电口只读、满速转速指纹保存/恢复、设备页换算、风扇自检检测、水泵曲线恢复、曲线编辑器 RPM 轴）。
- 用 Edge headless + 假原生桥复核：拖动一半时 `innerWidth` 保持 412 且底栏可见、两个标签高亮渐变；接线说明 5 行显示；特殊接线/两口并用界面与设备页 `≈508 RPM` 换算正常；曲线编辑器右侧 RPM 轴与节点换算正常。
- 真机待验证：不同 WebView 宽度下的底栏与高亮、实际风扇自检/水泵临时满速检测（含断连时的恢复路径）、转速换算显示。

### HTML 发布（已推送）

- `update/web-r16.zip`（页面修订 16）+ `update/release.json`（sequence 5）+ 重签 `update/manifest.json`；`apk` 条目保持 1.1.13 / revision 14 不变，`firmware` 条目保持 1.1.9 / revision 0。
- 已用发布公钥本地校验：签名有效；`web-r16.zip` 大小 252,351 字节，sha256 `1f59a22b561e685dbe8c0dc46e5f647641caeffdccea292c1872a009ebc35106`；APK/固件哈希与现有文件一致。
- **已推送到 GitHub**：`main` 分支提交 `7282a4f`。`web-r16.zip` 已从 raw.githubusercontent.com 回读，大小与 sha256 和本地完全一致；manifest.json 受 raw CDN 约 5 分钟缓存影响，推送后短暂仍可能读到 sequence 4，稍后重试即为 sequence 5。
- 已装 1.1.13 的设备在更新中心会看到 HTML 修订 16，APK 行保持“当前没有可用更新”。

### 真机待验证

- 不同 WebView 宽度下拖动一半：底栏可见、两标签高亮渐变、松手后落到目标页。
- 风扇自检检测转速、水泵临时写 100% 曲线检测并恢复（尤其检测中蓝牙断开、恢复失败提示）。
- 特殊接线两口并用保存后设备回读、以及与固件 `fan_en_group`/频率约束的实机行为。

## 2026-12-12 手机端 Web 修复（HTML 修订 15）

### 范围与发布约束

- 只改 `mobile/web/`（HTML/CSS/JS）以及对应测试、文档；`mobile/android`、`mobile/ios` 原生代码未改。
- **本轮不涉及 APK 变动，不需要编译新版本 APK，也不需要发布新 APK。** 当前 APK 保持 1.1.13（versionCode 14、内置页面修订 14）。
- 修复要送到手机端只需发布 HTML 更新：页面修订 14 → 15，`minApk` 仍为 14，APK 发布条目不变。
- 下一轮真正构建 APK 时，才需要把 `mobile/android/app/build.gradle.kts` 的 `webRevision` 默认值从 14 改为 15（本轮不动，避免被理解成 APK 变动）。

### 本轮修复

1. **风扇设置「最小启动占空比」的「?」气泡被屏幕左边裁掉**
   - 原因：气泡固定 `right:0`，左列字段宽度不够，气泡向左溢出视口。
   - 修复：`app.js` `openInfoBubble` 增加 `positionInfoBubble`，按按钮与视口夹取 `left/top`，下方放不下时翻到上方、再按视口纵向夹一次；`styles.css` 气泡宽度改为 `calc(100vw - 40px)` 上限并允许滚动。负载接线、第三条线等新「?」也用同一套定位。
2. **负载接线缺少说明和选项（三线、三线的第三根线是 PWM 还是测速）**
   - 「负载接线」改为按线数选择：两根线 / 三根线 / 四根线；选三根线时，右侧出现「第三条线功能」，可选测速（FG）或 PWM 控制线。
   - 映射：两线 → `two_wire`；三线 + 测速 → `three_wire`；三线 + PWM → `independent_pwm`；四线 → `four_wire`。水泵的 `three_wire` 会被固件拒绝，所以水泵三线只提供 PWM。
   - 「负载接线」新增「?」接线说明气泡；每种模式下方保留说明；4 线与斩波模式互切时仍自动切换默认频率（25000 ↔ 250 Hz），三线内部测速↔PWM 也走同一套默认值。
   - 保存前本地预检共用 `FAN_EN` 约束：任一只风扇改成两线/三线时，若两只风扇会被拆到不同组（例如只有风扇 A 改了频率），直接给出可操作提示，不再等设备返回 `fan_en_group`。
3. **更新中心 APK 下载时进度条显示在 HTML 行下面**
   - 原因：APK/HTML 共用一个面板底部进度区。
   - 修复：`index.html` 把进度区拆成 APK 行、HTML 行各自一份；`app.js` 按行更新并在下载结束后收起；下载/检查期间收起动作按钮，完成后再显示「下载 APK」或「安装 APK」。顺带修掉后台状态检查可能把正在下载的行重绘成普通动作按钮的问题；HTML 摘要带上修订号，避免“同版本可更新”的困惑。
4. **蓝牙连接里的「设备名称」去掉**
   - 删除设置页蓝牙面板内的「设备名称」输入框和「更新名称」按钮（以及对应样式和前端改名逻辑），设置页不再展示或提供改名入口。
   - 扫描列表/已连接行显示的仍是原生 `connected` 事件带来的 BLE 名称；`thermoBridge.rename(name)` 原生桥接动作保留兼容，原生代码未改。
5. **打开 App 自动连接已配对设备**
   - 页面首帧后自动 `scan()`；收到设备后先等 1.2 秒收集窗口：只发现一台时自动 `connect()`，发现多台时停止自动扫描并在蓝牙面板提示在列表中选择，避免连错设备或触发陌生设备配对。
   - 15 秒未发现设备则停止扫描并在面板内提示手动重试；扫描失败/权限被拒不弹错误横幅，只保留面板提示。
   - 找到唯一设备后立即取消“未发现设备”超时，连接阶段交给原生配对/GATT 超时与 `connected`/`disconnected`/`error` 事件收尾，慢配对不会再误报。
   - 注意原生 `startScan()` 内部先 `stopScan()`，会先发一次 `scanState{scanning:false}` 再发 `scanning:true`；前端不能把前一个 false 当成扫描结束（本轮曾因此让自动连接一启动就自我终止，已修）。
   - 用户手动断开或手动扫描后，本次页面会话不再自动连接；从后台回到前台仍未连接时会再尝试一次（仅支持 rAF 的新内核启用）。
   - 依赖现有 `scan`/`connect` 桥接动作，未新增原生接口。

### 验证

- `node --test scripts/test-mobile-ble-bridge.cjs scripts/test-thermal-tools.cjs scripts/test-mobile-updates.cjs`：59 项全部通过（含新增自动连接、负载接线、气泡定位、行内进度、FAN_EN 本地预检用例）。
- 用 Edge headless + 假原生桥在 412×915 视口复核：
  - 风扇设置「最小启动占空比」气泡完整可见（left=8、宽度 300，未再越界）；
  - 三线时右侧出现「第三条线功能」，说明随模式更新；
  - APK 下载进度只出现在 APK 行，HTML 进度在 HTML 行，下载中不再显示动作按钮；
  - 蓝牙面板不再有「设备名称」输入框，首帧后自动进入「蓝牙已连接」。
- 独立子 agent 按原生 `MainActivity.kt` / `MainViewController.swift` 的真实事件顺序重放审查；据此修复了自动连接对 `scanState{scanning:false}` 噪声的误判、慢连接超时误报、多设备连错风险、权限 `error` 事件路径和 FAN_EN 保存预检。
- Edge headless 按原生事件顺序（`scanState false → true → deviceFound`）重放：不点任何按钮，约 2.9 秒后自动进入「蓝牙已连接」，面板提示自动清除。
- 真机待验证：自动连接首次的权限/系统配对弹窗、断开后回前台的重试、更新中心真实下载进度，以及不同屏宽下的气泡位置。

### HTML 发布（已推送）

- 已按“只发 HTML、不发 APK”生成发布物：`update/web-r15.zip`（页面修订 15）+ `update/release.json`（sequence 4）+ 重签的 `update/manifest.json`。
- 清单内容：`apk` 条目保持 `app-1.1.13.apk`（1.1.13 / revision 14）不变，不会给已装 1.1.13 的设备推送 APK；`html` 条目为 `web-r15.zip`（1.1.13 / revision 15，`minApk` = 14）；固件条目保持 1.1.9 / revision 0。
- 签名与哈希已用发布公钥本地校验通过（ECDSA P-256，html 包 `update/web-r15.zip`，大小 242,500 字节，sha256 `71f1fef129663cbfddb5b20114dbb3658a021820c2358edbde0837af36796fe6`；APK/固件条目的哈希与现有文件一致）。
- 页面摘要现在会同时显示 HTML 的版本与修订号，避免“同版本可更新”的困惑。
- **已推送到 GitHub**：`main` 分支提交 `5df8b79`。已从 `raw.githubusercontent.com` 回读校验：远程 manifest 与本地 sha256 完全一致（sequence 4 / html revision 15），`web-r15.zip` 返回 200 / 242,500 字节，`app-1.1.13.apk` 仍为 200 / 1,290,661 字节（APK 未变）。
- GitHub raw 有约 5 分钟缓存：推送后手机端首次检查可能仍读到旧清单，稍等重试即可；APK 行保持“当前没有可用更新”，HTML 行会出现修订 15 的更新并可「立即刷新 / 下次打开」。
- 若后续决定连 APK 一起发布，仍需按原流程递增 `versionCode` / `versionName`、重编 APK、并把 `webRevision` 改为 15 后重新出清单；本轮没有做这些。
