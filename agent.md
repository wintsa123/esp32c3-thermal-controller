# agent.md

本文件记录每轮交办的改动范围、结论与验证结果，供下一位 agent 接续。最新记录写在最上面。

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
