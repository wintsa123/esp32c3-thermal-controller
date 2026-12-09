# 温控器接口协议 v1

本文是固件、手机端共享的协议基线。所有多字节整数按小端编码；BLE JSON 使用 UTF-8。

## BLE GATT

自定义服务 UUID：`a34f0000-7b8c-4d1a-9e22-6f83e0d10000`。全部特征要求加密并 bonding。

- 配置：`a34f0001-7b8c-4d1a-9e22-6f83e0d10000`，读写，上限 4096 字节。
- Wi-Fi：`a34f0002-7b8c-4d1a-9e22-6f83e0d10000`，写入 `{"ssid":"...","password":"..."}`。JSON 上限 256 字节，SSID 最多 32 个 UTF-8 字节。凭据不得回显到状态、日志或配置读取中。
- 状态（STATUS）：`a34f0003-7b8c-4d1a-9e22-6f83e0d10000`，读写，读取上限 1024 字节；仅接受单字节 `0x03` 快照命令，拒绝其他写入。不使用 GATT 通知，手机应轮询读取。
- 控制：`a34f0004-7b8c-4d1a-9e22-6f83e0d10000`，写入，上限 256 字节。支持重命名和 `ota.authorize`。ROM 下载仅支持 UART0 的 `DOWNLOAD` 命令，不提供手机 BLE 下载入口。

### 控制对象

CONTROL 特征只接受以下两种 JSON，均带 `schemaVersion: 1` 且不允许未知字段：

```json
{"schemaVersion":1,"op":"rename","name":"温控器"}
{"schemaVersion":1,"op":"ota.authorize"}
```

JSON 对象的**字段顺序不敏感**，两端按字段名解析，不能按原始字节逐字比较。

- `rename`：`name` 校验与 `deviceName` 相同（1..24 个 Unicode 字符，且 UTF-8 编码后不超过 96 字节），成功后持久化并同步到配置对象与状态对象。
- `ota.authorize`：签发一次性上传令牌，结果只通过状态对象的 `ota.uploadToken` 返回，令牌不出现在日志或配置读回中。
- 未知 `op`、缺失字段、多余字段、版本不符或超长一律整体拒绝，且不得部分应用。

### BLE 分帧

为兼容默认 ATT MTU 23，JSON 不使用 ATT 长写。单次 GATT 写载荷最多 20 字节；分帧事务必须串行完成：

- 写 JSON：先单独写 `0x01 + uint16 little-endian JSON 字节长度`，再写一个或多个 `0x02 + 1..19 字节 JSON`。总长度必须与拼接长度完全相等。每个分片等待 GATT 写响应；末片成功响应表示 JSON 已通过语法与取值校验并被设备接受。配置的应用与持久化在设备端随后（毫秒级）完成，因此写入后如需确认，应重新读取配置或状态，而不是假定同一连接上立刻可见。
- 读取配置或状态：先向对应特征写单字节 `0x03` 建立快照，再反复读同一特征。响应为 `0x04 + 1..19 字节`（有后续）或 `0x05 + 1..19 字节`（末帧）。移除帧类型字节并按序拼接 UTF-8 JSON。
- 长度、分片顺序、特征或连接错误均拒绝。开始新的写事务、断连或连接安全状态丢失会清除未完成事务；发生错误后应从头重试。每种 JSON 仍受对应特征上限约束。

JSON 对象均带 `schemaVersion: 1`（Wi-Fi 凭据对象除外）。未知版本、字段、输出 ID 或越界值必须拒绝，不能部分应用。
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

输出 ID 固定为 `fan_a`、`fan_b`、`pump`。每个物理输出必须且只能属于一个组；组内所有输出使用组曲线的相同占空比，频率必须一致。`tachOutput` 可为组内任一输出或 `null`。每条曲线有 2–16 个节点，温度严格递增且范围为 -40..150 °C，占空比范围 0..100%。组内输出频率范围 1..40000 Hz，风扇接口默认 25 kHz；泵频率由具体负载配置。PPR 范围 1..16，最小启动占空比 0..100%。

设备名称（`deviceName` 与 CONTROL 的 `rename.name`）长度按 **Unicode 字符数**计为 1..24，且编码后不超过 96 个 UTF-8 字节；空名称、超长或含控制字符一律拒绝。手机端与固件端使用同一规则，避免中文名称在两端判定不一致。

`mode` 取 `two_wire`、`four_wire` 或 `independent_pwm`。当前板的风扇电源 GPIO6 同时控制 J3/J6，水泵电源 GPIO5 控制 J2。`two_wire` 仅以 GPIO 电源启停，忽略曲线的中间 PWM 占空比（0 为关，非零为开）。电源侧斩波未实测前禁止启用。其他模式走对应反相开漏 PWM。GPIO 输出组不能改变板级固定映射；组配置只决定相同曲线、频率和占空比的同步逻辑。

## 状态对象

```json
{
  "schemaVersion": 1,
  "firmwareVersion": "1.0.0",
  "deviceName": "温控器",
  "temperatureC": 42.5,
  "faults": [],
  "outputs": {
    "fan_a": {"dutyPercent":55,"rpm":1200},
    "fan_b": {"dutyPercent":55,"rpm":null},
    "pump": {"dutyPercent":35,"rpm":null}
  },
  "wifi": {"connected":true,"ipv4":"192.168.1.25"},
  "ota": {"state":"idle","progressPercent":0,"error":null,"uploadToken":null}
}
```

故障字符串：`ntc_short`、`ntc_open`、`adc_error`、`over_temperature`。温度不可用时 `temperatureC` 为 `null`。超温和探头/ADC 故障必须在设备端蜂鸣报警并请求风扇全速；温控任务不得依赖手机或网络在线。

## 配网及 OTA

BLE 加密写入 Wi-Fi 凭据后，设备连接网络；手机轮询状态 JSON 获取 `wifi.ipv4`。开始 OTA 前，手机发送 `ota.authorize` 并从加密状态特征取得 `ota.uploadToken`。令牌有效期 5 分钟、只能成功使用一次；手机通过明文 HTTP（非 TLS）的 `POST /api/v1/ota` 上传原始 ESP-IDF app 镜像，并设置 `Authorization: Bearer <token>`。Bearer token 即使只在可信 LAN 内传输，仍可能被同网段监听者截获；不得将该接口暴露到公网。镜像最大 1,966,080 字节（1.875 MiB，与 OTA 分区上限一致）；服务器仅接受 Wi-Fi STA 地址，拒绝缺少/无效令牌、非镜像、超长或校验失败的上传。镜像写入 inactive OTA 分区并完成 ESP-IDF 镜像校验后切换启动分区。新固件启动时完成最小硬件初始化和配置读取后确认有效，否则执行回滚。

OTA 服务的响应约定（手机端只依据 HTTP 状态码判定，响应体可为空）：

| 状态码 | 含义 |
| ---: | --- |
| 200 | 镜像已写入并校验通过，启动分区已切换 |
| 400 | 请求格式错误：镜像为空、非 ESP-IDF app 镜像、镜像校验失败 |
| 401 | 令牌缺失、过期、已使用或与签发值不符 |
| 404 | 非 `POST /api/v1/ota` |
| 405 | 方法不是 `POST` |
| 409 | 已有 OTA 上传会话进行中 |
| 413 | 超过 1,966,080 字节 |
| 500 | 写入或切槽失败，启动分区未改变 |

服务不返回重定向（3xx），不启用 TLS。失败时不得留下可启动的半写入槽。

令牌只在**镜像成功写入 inactive 槽并切换启动分区后**才被核销：失败的上传不消耗令牌，
可在剩余有效期内直接重试，无需重新发送 `ota.authorize`。同一时刻只允许一个 OTA 上传会话。

## UART0 救援

UART0 115200、8N1，接受 ASCII 行命令（CR、LF 或 CRLF 结束）。合法 `DOWNLOAD` 命令执行成功时，复位前准确应答为 `OK DOWNLOAD GPIO9=LOW RESET\r\n`；该应答仅表示已发送复位前确认，不代表芯片已进入 ROM 下载模式或 ROM 握手成功，必须另行验证 ROM 握手。合法命令执行失败返回 `ERR EXECUTION\r\n`；语法或字符错误返回 `ERR COMMAND\r\n`，空行忽略。进入 ROM 后由外部 3.3 V TTL 工具经 J5 RX/TX 烧录；J5 VCC 保持空置。

