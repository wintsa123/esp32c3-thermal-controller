# 温控器接口协议 v1

本文是固件、手机端共享的协议基线。1.1.4 为既有行为基线；运行统计、**运行记录（时间序列）**、曲线事务写入、临时风扇控制及 `three_wire` 是 v1 的增量能力，不应假定旧固件支持。**2 线/3 线负载的 EN 斩波调速**（见「配置对象」的 `mode` 语义）同样是增量能力：旧固件只把 `two_wire`/`three_wire` 当通断，读到 `dutyPercent` 也不做斩波。所有多字节整数按小端编码；BLE JSON 使用 UTF-8。

## BLE GATT

自定义服务 UUID：`a34f0000-7b8c-4d1a-9e22-6f83e0d10000`。全部特征要求加密并 bonding。

- 配置：`a34f0001-7b8c-4d1a-9e22-6f83e0d10000`，读写，上限 4096 字节。
- 旧 Wi-Fi：`a34f0002-7b8c-4d1a-9e22-6f83e0d10000`。保留原 GATT 属性布局、句柄及写入属性，避免 Android 缓存的句柄与新固件错位；实际拒绝所有写入，不接收路由器凭据。热点开关走 CONTROL 特征。
- 状态（STATUS）：`a34f0003-7b8c-4d1a-9e22-6f83e0d10000`，读写，读取上限 1024 字节；仅接受单字节 `0x03` 快照命令，拒绝其他写入。不使用 GATT 通知，手机应轮询读取。
- 控制：`a34f0004-7b8c-4d1a-9e22-6f83e0d10000`，写入，上限 256 字节。支持重命名、`wifi.setEnabled`、`ota.authorize` 和临时风扇控制。ROM 下载仅支持 UART0 的 `DOWNLOAD` 命令，不提供手机 BLE 下载入口。

- 蓝牙 OTA：`a34f0005-7b8c-4d1a-9e22-6f83e0d10000`，仅加密的带响应二进制写入（不支持无响应写入或 ATT 长写）。

- 运行统计：`a34f0006-7b8c-4d1a-9e22-6f83e0d10000`，新增可选特征，加密读写并要求 bonding，单路快照 JSON 上限 3072 字节。旧固件缺少此特征不影响原有连接与调速。

### 控制对象

CONTROL 特征只接受以下 JSON，均带 `schemaVersion: 1` 且不允许未知字段：

```json
{"schemaVersion":1,"op":"rename","name":"温控器"}
{"schemaVersion":1,"op":"wifi.setEnabled","enabled":true}
{"schemaVersion":1,"op":"ota.authorize"}
{"schemaVersion":1,"op":"system.reboot"}
{"schemaVersion":1,"op":"reboot.schedule","enabled":true,"mode":"daily","weekday":0,"hour":3,"minute":30,"delaySeconds":3600}
{"schemaVersion":1,"op":"fan.selfTest","output":"fan_a"}
{"schemaVersion":1,"op":"fan.fullSpeed","output":"fan_b"}
{"schemaVersion":1,"op":"fan.stop"}
```

JSON 对象的**字段顺序不敏感**，两端按字段名解析，不能按原始字节逐字比较。

- `rename`：`name` 校验与 `deviceName` 相同（1..24 个 Unicode 字符，且 UTF-8 编码后不超过 96 字节），成功后持久化并同步到配置对象与状态对象。
- `wifi.setEnabled`：`enabled` 必须为 JSON 布尔值。开关保存在现有 `storage` 分区，使用独立双槽和 CRC，不改动原数据布局。只有保存成功才返回末帧成功 ACK；保存失败返回写入错误，不应用新设定。ACK 确认的是设定已保存，不代表热点已启停；客户端应轮询 `STATUS`，以 `wifi.apActive` 和 `wifi.error` 确认结果。
- `ota.authorize`：为 Wi-Fi HTTP OTA 签发一次性上传令牌，结果只通过状态对象的 `ota.uploadToken` 返回，令牌不出现在日志或配置读回中。
- `system.reboot`：立即重启设备。固件先回复写 ACK，再结束并保存运行记录、软复位；OTA 或临时控制进行中拒绝。客户端收到 ACK 后应等待 BLE 断开并重新连接，不能把 ACK 当成已完成。
- `reboot.schedule`：每天/每周定时重启设置。`enabled` 为布尔；`mode` 为 `daily` 或 `weekly`；`weekday` 0..6（0=周一，`daily` 忽略）；`hour` 0..23；`minute` 0..59；`delaySeconds` 为 App 按手机本地时间算出的距下一次重启秒数（1..1209600）。固件只保存配置并按倒计时执行，不依赖联网对时；到点重启后按 `daily`=86400 / `weekly`=604800 秒自动顺延下一周期。重新连接 App 时会重新校准倒计时。写失败不 ACK。
- 未知 `op`、缺失字段、多余字段、版本不符或超长一律整体拒绝，且不得部分应用。

#### 临时风扇控制

- `fan.selfTest`、`fan.fullSpeed` 必须带 `output`，只接受 `fan_a` / `fan_b`；`fan.stop` 不带 `output`，用于退出当前临时控制并恢复自动。`pump` 不是合法目标。
- 自检只针对配置为 `three_wire` 或 `four_wire`、接有 FG 测速线的风扇。固件对目标接口施加满速 **10 秒**，前 **3 秒**为起转段，不纳入结果；仅对随后完全位于自检测量段内的完整测速窗口统计最大 RPM。自检读取目标接口的 FG，不受组内 `tachOutput` 选择限制。无有效脉冲时 `maxRpm` 为 `null`，不是 0 RPM。2/3 线目标的"满速"是共用 `FAN_EN` 的斩波占空比 100%。
- 一键满速最长 **30 秒**，仅用于有独立 PWM 调速能力的 `four_wire` / `independent_pwm` 风扇。若共用 `FAN_EN` 使设备无法保持其他没有独立速度控制的输出原有状态，不能提供该单口满速。`three_wire` / `two_wire` 没有独立的第 4 脚调速通道，不提供单口满速；它们的自检启用共用供电时另一个风扇口也会一起上电（2/3 线时两台风扇都按同一个斩波档位运行）。
- 固件负责计时。停止、到时、BLE 断开或进入故障保护均退出临时控制；故障保护始终优先。OTA、配置写入与临时控制互斥。临时操作不改持久化曲线，不强制水泵满速。客户端以加密 `STATUS.temporaryFan` 回读显示进度和结果，不能把写入 ACK 当成完成。

### BLE 分帧

为兼容默认 ATT MTU 23，JSON 不使用 ATT 长写。单次 GATT 写载荷最多 20 字节；分帧事务必须串行完成：

- 写 JSON：先单独写 `0x01 + uint16 little-endian JSON 字节长度`，再写一个或多个 `0x02 + 1..19 字节 JSON`。总长度必须与拼接长度完全相等。每个分片等待 GATT 写响应；末片成功响应表示 JSON 已通过语法与取值校验并被接受。`wifi.setEnabled` 另要求在末片成功 ACK 前完成保存。配置的应用和热点实际启停应通过读回确认。
- 读取配置或状态：先向对应特征写单字节 `0x03` 建立快照，再反复读同一特征。响应为 `0x04 + 1..19 字节`（有后续）或 `0x05 + 1..19 字节`（末帧）。移除帧类型字节并按序拼接 UTF-8 JSON。
- 读取运行统计：向统计特征写两字节 `[0x03, 输出编号]` 建立单路快照，编号 `0/1/2` 分别为 `fan_a` / `fan_b` / `pump`。只接受此长度与编号；随后从同一特征读取，复用 `0x04` / `0x05` 帧，拼接后的 JSON 最多 3072 个 UTF-8 字节（不含帧头）。三路可分别读取，无需先读其他路。
- 长度、分片顺序、特征或连接错误均拒绝。开始新的写事务、断连或连接安全状态丢失会清除未完成事务；发生错误后应从头重试。每种 JSON 仍受对应特征上限约束。

JSON 对象均带 `schemaVersion: 1`。未知版本、字段、输出 ID 或越界值必须拒绝，不能部分应用。

## 配置对象

```json
{
  "schemaVersion": 1,
  "deviceName": "温控器",
  "overTempC": 90,
  "ntcSupplyMv": 3300,
  "outputs": [
    {"id":"fan_a","mode":"four_wire","frequencyHz":25000,"minStartPercent":25,"ppr":2},
    {"id":"fan_b","mode":"four_wire","frequencyHz":25000,"minStartPercent":25,"ppr":2},
    {"id":"pump","mode":"four_wire","frequencyHz":25000,"minStartPercent":30,"ppr":2}
  ],
  "groups": [
    {"id":"fan_group","outputs":["fan_a","fan_b"],"tachOutput":"fan_a","curve":[[25,0],[35,25],[60,100]]},
    {"id":"pump_group","outputs":["pump"],"tachOutput":"pump","curve":[[25,0],[35,30],[60,100]]}
  ]
}
```

输出 ID 固定为 `fan_a`、`fan_b`、`pump`。每个物理输出必须且只能属于一个组；组内所有输出使用组曲线的相同占空比，频率必须一致。`tachOutput` 可为组内任一输出或 `null`。每条曲线有 2–16 个节点，温度严格递增且范围为 0..90 °C，占空比范围 0..100%。节点之间线性插值，区间外沿用最近节点的输出。该百分比是 PWM 占空比，并非转速 RPM。组内输出频率范围 1..40000 Hz；PPR 范围 1..16，最小启动占空比 0..100%。

`frequencyHz` 的取值范围、存储格式与默认值都不变，但**含义随 `mode` 变化**：

- `four_wire` / `independent_pwm`：第 4 脚控制脚的 **PWM 载波频率**（散热风扇按 Intel 规范取 25 kHz）；
- `two_wire` / `three_wire`：**EN 斩波频率**，建议 **100–1000 Hz**。默认的 25000 在 2/3 线模式下会因供电大电容平滑而基本失去调速效果，客户端把某路切成 2/3 线时应显式下发斩波频率。

`minStartPercent` 对**所有** `mode` 生效：2/3 线模式下低占空比可能无法起转，曲线给出的非零占空比会被抬升到该门限（组内取最大值）。

`mode` 取 `two_wire`、`three_wire`、`four_wire` 或 `independent_pwm`。Rev I 风扇电源 `FAN_EN`（GPIO6）同时控制 J3.2/J6.2，水泵电源 `PUMP_EN`（GPIO5）控制 J2.2；三路输出都是第 2 脚供电，第 4 脚（`GPIO4`/`GPIO18`/`GPIO19`）是**反相开漏** PWM 控制脚。

| mode | 调速目标 | 占空比语义 |
| --- | --- | --- |
| `four_wire` / `independent_pwm` | 第 4 脚控制脚（反相开漏） | `dutyPercent` = **接口释放比例**：100 = 恒释放（全速），0 = 恒拉低 |
| `two_wire` / `three_wire` | **EN 脚斩波**（非反相） | `dutyPercent` = **导通占空比**：0 = 恒低（断电），100 = 恒高（全速、无斩波） |

- 2/3 线负载没有控制脚，调速**只能**由固件在 EN（供电开关）上斩波实现。`STATUS` 中这两种模式的 `dutyPercent` 就是斩波占空比，`0` 表示该路断电；4 线模式仍是接口释放比例。
- 两只风扇共用 `FAN_EN`（GPIO6），只能存在**一个**斩波档位：`FAN_EN` 的斩波占空比取两只风扇要求值的**最大值**（安全侧，不让任何一只欠供电），"是否上电"取两者的 OR。4 线风扇只要上电就需要满档供电，因此当两只风扇一只 4 线、一只 2/3 线且都上电时，`FAN_EN` 会保持 100%（2/3 线那一路得不到斩波调速）；应尽量让同组风扇使用相同的接线模式。
- 固件按固定顺序（`fan_a`、`fan_b`）取**第一个** 2/3 线风扇输出驱动 GPIO6；另一个 2/3 线风扇输出不额外占用该脚（其通道保留在原控制脚并恒释放）。两只风扇本来就共用同一路受控 12 V，不会有两个独立供电档位。
- 因此：**任一只风扇为 `two_wire` / `three_wire` 时，两只风扇必须属于同一个组**（同曲线、同频率），否则整份配置被拒绝（错误码 `fan_en_group`）。泵有自己的 `PUMP_EN`，不受此约束。
- `mode` 决定 LEDC 通道挂在第 4 脚控制脚还是 EN 脚，**开机时决定、运行期不能改**：客户端修改任一输出的 `mode`（或 `frequencyHz`）后设备会软件复位，必须以复位后的回读为准，不能假定写入后立即生效。
- `three_wire` 表示"共用供电 + 独立 FG 测速、无独立调速通道"的接线；它的供电不再是纯通断，而是与其他 2/3 线负载共用同一个斩波档位。`four_wire` 和 `independent_pwm` 走对应反相开漏 PWM。
- GPIO 输出组不能改变板级固定映射；组配置只决定相同曲线、频率和占空比的同步逻辑。设备不会把已保存的接线模式自动转成 `three_wire`。

上板必须用**示波器**确认 EN 驱动级能否按斩波频率工作：探头接 J3.2/J6.2（风扇）或 J2.2（水泵）与 GND，核对①实测频率与 `frequencyHz` 一致、②实测占空比与 `dutyPercent` 一致、③负载在曲线最低占空比下能起转。若 EN 是带软启动的负载开关，或后级有大电容，就只能低频斩波（100–1000 Hz，必要时更低），高频会被平滑成近似直流而失去调速效果；三线在满供电下的 FG 测速可以单独验收。

设备名称（`deviceName` 与 CONTROL 的 `rename.name`）长度按 **Unicode 字符数**计为 1..24，且编码后不超过 96 个 UTF-8 字节；空名称、超长或含控制字符一律拒绝。手机端与固件端使用同一规则，避免中文名称在两端判定不一致。

`overTempC` 为 0..90 °C（含端点），默认 90 °C。达到门限即蜂鸣并请求含风扇的输出组全速；NTC 供电校准 `ntcSupplyMv` 为 2500..3600 mV。配置工作区间不截断 NTC 实际测温。

### 仅替换指定组曲线

通过 CONFIG 写入，复用现有的 `0x01` / `0x02` 事务及 4096 字节上限。不新增特征或改变 CONFIG 完整对象的读回格式：

```json
{
  "schemaVersion": 1,
  "op": "curves.replace",
  "groups": [
    {"id":"fan_group","outputs":["fan_a","fan_b"],"curve":[[25,0],[35,25],[60,100]]}
  ]
}
```

- `groups` 仅列要替换的组。设备按当前配置验证组 ID 与 `outputs` 成员，拒绝未知或重复组、成员不匹配、缺失或未知字段，以及非有限数值、乱序或超范围曲线。任一组不合法则整笔拒绝。
- 仅替换指定组的 `curve`；未列出的曲线，以及全部分组成员、测速口、接线、频率、探头校准与保护设定均保持不变。
- App 确认后只发一笔 CONFIG 写事务；末片 ACK 不等于保存成功。之后读回完整 CONFIG 核对目标曲线，以设备回读为成功依据。回读不可用或不匹配时不得宣告成功，也不应自动重复提交。
- AI 回传不是 BLE 写入对象，只允许 `{"schemaVersion":1,"groups":[{"id":"fan_group","curve":[[25,0],[60,100]]}]}`。`op`、`outputs` 及任何非曲线字段均不是 AI 回传的一部分；App 用当前设备配置补齐 `outputs` 后才组装 `curves.replace`。

## 状态对象

```json
{
  "schemaVersion": 1,
  "firmwareVersion": "1.1.4",
  "deviceName": "温控器",
  "temperatureC": 42.5,
  "faults": [],
  "outputs": {
    "fan_a": {"dutyPercent":55,"rpm":1200},
    "fan_b": {"dutyPercent":55,"rpm":null},
    "pump": {"dutyPercent":35,"rpm":null}
  },
  "wifi": {"connected":false,"ipv4":null,"enabled":false,"apActive":false,
    "ssid":null,"password":null,"apIpv4":null,"error":null},
  "ota": {"state":"idle","progressPercent":0,"error":null,"uploadToken":null,
    "transports":{"wifi":true,"ble":true}},
  "reboot": {"enabled":false,"mode":null,"weekday":0,"hour":3,"minute":0,"nextInSeconds":null}
}
```

故障字符串：`ntc_short`、`ntc_open`、`adc_error`、`over_temperature`。温度不可用时 `temperatureC` 为 `null`。超温和探头/ADC 故障必须在设备端蜂鸣报警并请求风扇全速；温控任务不得依赖手机或网络在线。

`reboot` 为定时重启状态：`enabled` 表示是否启用；`mode` 取 `daily` / `weekly`（关闭时为 `null`）；`weekday` 0..6（0=周一）；`hour`/`minute` 为设定的本地时刻；`nextInSeconds` 为固件按倒计时报告的距下次重启秒数（关闭或未校准时为 `null`）。旧固件没有此字段，客户端应隐藏定时重启操作并提示升级固件。

支持临时风扇控制的固件会在加密 BLE `STATUS` 中增加以下字段；旧固件可没有此字段。状态仍受 1024 字节上限约束，且不包含温区统计：

```json
{
  "temporaryFan": {
    "state":"idle",
    "mode":null,
    "output":null,
    "remainingSeconds":0,
    "maxRpm":null
  }
}
```

`state` 取 `idle`、`running`、`completed`、`stopped`；`mode` 取 `self_test`、`full_speed` 或 `null`；`output` 取 `fan_a`、`fan_b` 或 `null`。`remainingSeconds` 为固件报告的剩余秒数，正常到时为 `completed`，提前退出为 `stopped`。`maxRpm` 为自检完整窗口内测得的最大 RPM，没有有效测量或自检被取消时为 `null`；`full_speed` 不产生自检测速结果。

## 运行统计快照

统计特征每次只返回一条输出的快照，例如：

```json
{
  "schemaVersion": 1,
  "generation": 7,
  "output": "fan_a",
  "bins": [
    {"lowerC":25,"upperC":30,"samples":8,"averageDutyPercent":32,
     "rpmSamples":6,"averageRpm":1130},
    {"lowerC":30,"upperC":35,"samples":2,"averageDutyPercent":40,
     "rpmSamples":0,"averageRpm":null}
  ]
}
```

- `generation` 为无符号 32 位整数，标识当前统计代次。分别读取三路时，不要拼接不同代次的统计；设备重启或温控参数变更会清空统计并开始新一代。此代次不是时间戳，也不用于跨重启排序。
- 统计覆盖 0–90 °C 的 18 个 5 °C 温区；各桶包含 `lowerC`、不含 `upperC`，最后一个桶也包含 90 °C，范围外不入桶。`bins` 为稀疏数组：仅包含有有效样本的桶；尚无样本时为 `[]`。`samples`、`averageDutyPercent` 记录输出百分比的有效样本数及平均值；`rpmSamples`、`averageRpm` 仅使用有效测速样本。`rpmSamples` 为 0 时，`averageRpm` 必须为 `null`，不是 0 RPM；输出百分比也不等于实测转速。
- ESP 无需手机在线，每 5 秒取一次常规温控样本。温度失效、故障保护、自检、临时满速及 OTA 期间均不计入常规统计。三路聚合共用的存储上限为 1 KiB 固定 RAM，不保留逐条时间序列，统计不写 Flash；温控配置仍按原流程持久化。
- 该特征是**旧版内存聚合**（按温区计数/均值，不落盘、无时间轴）；需要时间序列（时间-温度、风扇 A/B 转速折线）请使用下一节的运行记录与 HTTP 接口。

## 运行记录（时间序列）

运行记录把「**风扇工作段**」落盘成一条**时间序列**，供手机端画折线图（时间-温度、`fan_a`/`fan_b` 转速）。它与上面的 BLE 温区统计相互独立：统计是内存聚合，记录写 Flash 并通过设备热点 HTTP 提供。

### 记录段与采样

- **开始**：任一风扇输出（`fan_a` / `fan_b`）进入工作状态（控制层 `OutputCommand.power = duty > 0`）时，立刻开始一条新记录；记录起点即第 0 个采样点。
- **结束**：两个风扇都不再工作时结束这条记录（落盘并标记为已完成）。停止后再次开始工作 → 开一条**新记录**（新的 `id`）。
- 每 **3 000 ms** 采样一次（按 250 ms 控制 tick 的实际间隔累加，不新增任务/定时器）。开机时风扇若不工作，不产生记录。
- 记录写满一个槽（**1600** 点 ≈ 80 分钟）而风扇仍在工作时：**继续开下一条记录**（新 `id`、紧接下一个槽），不丢弃、不覆盖当前记录；10 个槽用完后环形覆盖最旧的一条。
- 一个采样点 5 字节（小端，**时间戳隐式**：第 `i` 个点的时间 = `i × periodMs / 1000` 秒）：

| 偏移 | 类型 | 含义 |
| ---: | --- | --- |
| 0 | `i8` | 温度整数 °C；**无效 `-128`**（`0x80`） |
| 1..3 | `u16` | `fan_a` 转速 RPM；**无效 `0xFFFF`** |
| 3..5 | `u16` | `fan_b` 转速 RPM；**无效 `0xFFFF`** |

- 温度取整规则：`round(centi‑°C / 100)` 后 clamp 到 `-127..127`；探头/ADC 无效写 `-128`。转速无效指该路没有有效 FG 测速（不是 0 RPM）。客户端必须先判哨兵再换算。

### 槽位布局（`storage` 分区）

运行记录使用两块空闲区共 **80 KiB**，划成 **10 个 8 KiB 槽位**（环形，覆盖最旧）：

```text
槽位 0、1 : 0x4000..0x8000    （旧版路由器凭据槽，已回收）
槽位 2..9 : 0x10000..0x20000  （原空闲区）
```

既有 config（`0x0000`/`0x2000`）、BLE bond（`0x8000`/`0xA000`）、热点开关（`0xC000`/`0xE000`）槽位与布局**一字不动**，不使用 nvs 或其它分区。

单槽内部（全部小端）：

```text
0..32        身份头：magic "TRC1" | version u8 | 保留 | id u32 | startUptimeSec u32 | periodMs u32 | 保留
32..8032     采样区：1600 点 × 5 字节
8032..8192   检查点日志：20 条 × 8 字节（追加式）
```

- 单槽容量 `1600` 点（采样区 8000 字节，按 4 点一组对齐后取 1600）；单条约 **80 分钟** @3 s；10 槽共 `16 000` 点 ≈ **13.3 小时**。
- **回收区如何安全复用**：旧路由器凭据记录的 magic 是 `"TCFG"`，与运行记录的 `"TRC1"` 不同，开机扫描天然跳过；真正复用一个槽位时，先**整槽擦除 8 KiB（两个 4 KiB 扇区）**，再写身份头。因此在第一次使用前，回收区里即使残留旧凭据也绝不会被误读或部分使用。

### 追加式写盘与掉电语义

- **每个槽只在记录开始时擦除一次**。之后采样数据与检查点都只做 NOR 编程（`write_nor`：把 1 写成 0，不擦除），不会为了更新 `count`/`crc` 反复擦写头部扇区。
- 采样先在 RAM 里攒 100 点（300 s = **5 分钟**），或满 4 点对齐的整数倍时，追加编程到采样区；随后在日志区**追加**一条 8 字节检查点 `(count u16, flags u8, 保留, crc32 u32)`，`crc32` 覆盖前 `count × 5` 字节采样。检查点日志最多 20 条，写满前会提前结束当前记录（保留最后一条给「已结束」标记），绝不写越界。
- 写入顺序是「先数据、后检查点」。掉电最多丢失**最近一次检查点之后**的采样（RAM 缓冲 + 已编程但未记检查点的数据），即 ≤5 分钟；恢复时从最后一条 CRC 校验通过的检查点重建，检查点/数据被撕裂或损坏时回退到上一条。
- 风扇停止、OTA 开始、重启/关机类事件都会强制落盘一次；风扇停止与重启前还会追加「已结束」检查点，因此记录状态（`complete`）在下次开机后仍然准确。
- 开机扫描：身份头 magic/version/period/id 不符、或没有任何 CRC 通过检查点的槽一律视为空槽跳过，`no_std` 下不会 panic。

### HTTP 接口

两个接口都由设备热点上的同一 HTTP 服务提供（明文 HTTP、`Connection: close`），**无鉴权**，仅热点可达。

#### `GET /api/v1/records`：记录列表

响应 `application/json; charset=utf-8`，记录**新→旧**排序；正在写入的当前记录也会列出（其 `samples` 是**已落盘**的采样数）。必须带 `Content-Length`；整体不超过 1.5 KiB（10 条记录足够）。

```json
{"schemaVersion":1,"samplePeriodMs":3000,"capacitySamples":1600,
 "records":[{"id":7,"startUptimeSec":1234,"periodMs":3000,"samples":512,"bytes":2592,"complete":false},
            {"id":6,"startUptimeSec":40,"periodMs":3000,"samples":1600,"bytes":8032,"complete":true}]}
```

- `id` 单调递增，跨重启继续；`samples` 为该记录**已落盘**的采样点数；`bytes` = `32 + samples × 5`（即 `/api/v1/records/<id>` 的响应体总长度）；`complete` 表示记录是否已结束（风扇停止 / 槽满）。
- 请求带非零 `Content-Length` 返回 400；非 `GET` 返回 405；其他路径 404。
- 列表只来自 RAM 元数据，OTA 进行中也照常返回。

#### `GET /api/v1/records/<id>`：单条记录数据

响应 `application/octet-stream`，`Content-Length` 精确，正文 = **32 字节头 + `sampleCount × 5` 字节采样点**：

| 偏移 | 类型 | 含义 |
| ---: | --- | --- |
| 0..4 | `[u8;4]` | magic `"TRC1"` |
| 4 | `u8` | version = 1 |
| 5..8 | — | 保留 0 |
| 8..12 | `u32` | `startUptimeSec` |
| 12..16 | `u32` | `periodMs` |
| 16..20 | `u32` | `sampleCount`（= 已落盘采样点数） |
| 20..24 | `u32` | `crc32`（IEEE 802.3），覆盖其后的 `sampleCount × 5` 字节采样点 |
| 24..32 | — | 保留 0 |

- 正文之后紧跟 `sampleCount × 5` 字节采样点（格式见上文「记录段与采样」）。只发送**已落盘**的采样；RAM 里未落盘的点不会出现在本接口（`Content-Length` 与之一致）。
- `<id>` 非十进制数字、或不存在 → **404**；非 `GET` → **405**；OTA 进行中（`ota_busy()`）→ **503** + `Retry-After: 30`。请求带非零 `Content-Length` 返回 400。
- 服务端分块读取/发送（不会一次构造 8 KiB 缓冲），客户端按 `Content-Length` 读完即可；`crc32` 可用于校验整段采样字节。

> 这两个运行记录接口与 `/log`、`/status`、OTA 的 `proof` 接口一样**无鉴权**，仅通过设备热点提供。不得通过转发等方式将接口暴露到公网；热点关闭后接口不可用。

## 设备热点与 OTA

### 设备热点

- 1.1.4 只支持设备热点（AP-only），不运行 STA、不接入家庭路由器；新版 App 移除家庭路由器 Wi-Fi 配置入口。升级后不读取、不删除旧凭据。
- **上电一律关闭**：热点只在用户于 App 里显式开启后才运行，设备上电或复位**不**恢复上一次的开关值（`wifi.enabled` 仍会持久化保存，仅作为用户最后一次选择的记录，不再用于开机自动开启）。开启后**空闲 10 分钟自动关闭**（任何 HTTP 请求或 DHCP 交互都算"有人用"并重置计时；**固件传输、校验与切槽期间绝不自动关闭**）。自动关闭等价于 `wifi.enabled=false`，并在 `wifi.error` 置 `wifi_idle_timeout`；用户可再次开启。关闭热点时会释放 Wi-Fi 控制器（`WifiController`），BLE 和本地温控不依赖热点。
- 热点按设备射频上限发射：`set_max_tx_power(80)` 即 **20 dBm**（驱动默认只给 5 dBm，信号明显偏弱）。
- `wifi.enabled` 是已保存的设定；`wifi.apActive` 才表示热点实际运行，`wifi.error` 为非 `null` 的错误码时表示启动失败。不要用旧 STA 字段 `wifi.connected`、`wifi.ipv4` 判断热点状态或寻址。`ota.transports.wifi` 表示固件支持 Wi-Fi OTA，不代表热点已启动。
- 每次实际启动热点（含复位后恢复开启）都会生成随机的 WPA2 8 位数字密码（可含前导零），并在 SSID 上添加独立随机会话后缀，避免手机复用旧密码。热点凭据只在内存中保存；运行期间通过加密 BLE 状态返回 `wifi.ssid`、`wifi.password`、`wifi.apIpv4`，未运行时三者为 `null`。
- 手机在系统 Wi-Fi 设置中加入当前会话的 SSID。设备地址为 `192.168.4.1`，DHCP 面向单台手机（`192.168.4.2`）。该网络只供本地直连，不提供互联网接入。

### Wi-Fi OTA

Wi-Fi OTA **仅在设备热点运行且手机已加入该热点时可用**。上传前，手机发送 `ota.authorize`，从加密 BLE 状态特征取得 `ota.uploadToken`。令牌有效期 5 分钟、只能成功使用一次；手机向 `192.168.4.1` 的 `POST /api/v1/ota` 上传原始 ESP-IDF app 镜像，并设置 `Authorization: Bearer <token>`。该接口使用明文 HTTP（非 TLS）；令牌可能被同网段监听者截获，不得将该接口暴露到公网。

镜像最大 1,966,080 字节（1.875 MiB，与 OTA 分区上限一致）。服务端拒绝缺少/无效令牌、非镜像、超长或校验失败的上传。镜像写入非活动 OTA 分区并完成 ESP-IDF 镜像校验后才切换启动分区。新固件执行最小硬件初始化与配置读取的自检后确认有效；若自检失败则回滚。令牌只在成功切换启动分区后核销，失败的上传可在剩余有效期内重试。同一时刻只允许一个 OTA 上传会话。

直连 ESP 热点时，Android 在发送镜像和令牌前，先在选定 Wi-Fi 网络请求 `GET /api/v1/ota/proof?nonce=<随机 32 个小写十六进制字符>`，不携带令牌。主板返回 `X-Thermo-Proof`，其值为 `SHA-256("thermo-ap-ota-v1:" + nonce + ":" + token)` 的小写十六进制摘要。客户端使用通过加密 BLE 获得的令牌校验应答，不符则拒绝上传，以免误连使用同一内网地址的其他设备。该检查不替代 TLS，不防主动转发和中间人。

OTA 服务的响应约定（手机端只依据 HTTP 状态码判定，响应体可为空）：

| 状态码 | 含义 |
| ---: | --- |
| 200 | 镜像已写入并校验通过，启动分区已切换 |
| 400 | 请求格式错误：镜像为空、非 ESP-IDF app 镜像、镜像校验失败 |
| 401 | 令牌缺失、过期、已使用或与签发值不符 |
| 404 | 路径不匹配 |
| 405 | 不支持的 HTTP 方法 |
| 409 | 已有 OTA 上传会话进行中 |
| 413 | 超过 1,966,080 字节 |
| 500 | 写入或切槽失败，启动分区未改变 |

服务不返回重定向（3xx），不启用 TLS。失败时不得留下可启动的半写入槽。

### 只读排障接口（`GET /log`、`GET /status`）

热点实际运行且手机已加入热点后，可以不接串口、不保持 BLE 连接，通过同一 HTTP 服务排障：

| 请求 | 响应 |
| --- | --- |
| `GET /log` | `text/plain; charset=utf-8`。设备最近的运行日志（环形缓冲，最近约 64 行，单次最多 6144 字节，按时间顺序保留**最新**的行）。内容与串口日志一致；默认构建不编译详细 BLE 日志，需额外启用 `ble-trace`。 |
| `GET /status` | `application/json`。与 BLE `STATUS` 特征同一份状态对象，但**已脱敏**：`wifi.ssid`、`wifi.password`、`wifi.apIpv4` 与 `ota.uploadToken` 一律为 `null`，另加 `ota.authorized`（布尔）表示当前是否已签发令牌。**明文通道永不下发凭据与令牌**——BLE 的 STATUS 特征要求加密 + bonding，两者不能等同。 |
| `GET /api/v1/records`、`GET /api/v1/records/<id>` | 运行记录列表与单条数据，格式见上文「运行记录（时间序列）」。只读，OTA 进行中数据接口返回 503 + `Retry-After`。 |

这些接口都**不携带令牌、也不消耗令牌**，不改变任何 OTA 状态；请求带非零 `Content-Length` 时返回 400；路径不匹配返回 404；非 `GET`/`POST` 返回 405（运行记录接口只接受 `GET`，其他方法一律 405）。响应一律 `Connection: close`。

`http://192.168.4.1/log`、`/status`、`/api/v1/records*` 与 OTA 的 `proof` 接口一样无鉴权，仅通过设备热点提供。没有开关记录时，须先通过 BLE 开启热点；热点关闭后，这些 HTTP 接口均不可用。不得通过转发等方式将接口暴露到公网。

### 蓝牙 OTA

蓝牙直传不需要 Wi-Fi 或 HTTP 令牌，但要求已加密的配对连接。手机使用独立 OTA 特征，串行写入并等待每帧 ATT 应答。单帧最多 `min(244, ATT_MTU - 3)` 字节（包括帧头）：

- `0x01 + uint32 LE`：开始，声明镜像总字节数，范围 1..1,966,080。
- `0x02 + 数据`：发送非空二进制镜像片段，按顺序拼接。
- `0x03`：提交。仅在接收长度完全一致、镜像校验通过并切换启动分区后应答成功，之后设备延迟重启。
- `0x04`：中止这个蓝牙连接的未完成会话；断连也会中止。失败后从头重传。

蓝牙和 Wi-Fi 共用 OTA 槽，不能同时上传。收到成功应答后应在设备重启、重新连接后读回固件版本。

## UART0 救援

UART0 115200、8N1，接受 ASCII 行命令（CR、LF 或 CRLF 结束）。合法 `DOWNLOAD` 命令执行成功时，复位前准确应答为 `OK DOWNLOAD GPIO9=LOW RESET\r\n`；该应答仅表示已发送复位前确认，不代表芯片已进入 ROM 下载模式或 ROM 握手成功，必须在实机上另行验证 ROM 握手。合法命令执行失败返回 `ERR EXECUTION\r\n`；语法或字符错误返回 `ERR COMMAND\r\n`，空行忽略。进入 ROM 后由外部 3.3 V TTL 工具经 J5 RX/TX 烧录；J5 VCC 保持空置。
