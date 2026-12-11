# 固件独立验证报告（thermal-core / thermal-controller）

> 验证者：`verifier`（独立验证 agent，不参与实现）。
> 本报告只写结论与证据，**未修改任何源码**；写入范围仅本文件。
> 独立验证夹具放在仓库外 `C:\Users\77077\thermal-verify\`（Rust 夹具 + Python 脚本），
> 目的是不复用作者自己的测试当作唯一证据。

## 0. 结论摘要

| 检查项 | 结论 | 证据位置 |
| --- | --- | --- |
| 工具链环境 | ✅ 符合预期 | §1 |
| 主机测试（快照 A，00:46，task-8 前） | ✅ 97 passed / 0 failed | §2.1.1 |
| 主机测试（快照 B，00:48，task-8 编辑中） | ⚠️ `tests/ota.rs` 11 failed（中间态，已被快照 C 取代） | §2.1.3 |
| 主机测试（快照 C，task-8 完成后） | ✅ **108 passed / 0 failed**（ota 27 个用例全绿） | §2.1.4 |
| 主机测试（快照 D，task-10/11 后，第一轮最新） | ✅ **120 passed / 0 failed**（新增 boot 9 例、ota 30 例） | §2.1.5 |
| 目标构建 `riscv32imc-unknown-none-elf --release` | ✅ exit=0 | §2.2 |
| 依赖版本（esp-hal 1.2.3 + esp32c3） | ✅ | §2.3 |
| 分区表（4 MB、双 0x1E0000 槽、对齐） | ✅ | §2.4 |
| 镜像大小 ≤ 1,966,080 且含 esp_app_desc | ✅ 139,728 B / magic@32 | §2.5 |
| 协议一致性（逐条） | ✅ 无功能性不一致（2 条观察项） | §2.6 |
| 引脚一致性（逐行） | ✅ 13/13 一致 | §2.7 |
| 恶意/边界输入（14 项，独立夹具） | ✅ ALL PASS，无 panic | §2.8 |
| 真实镜像 OTA 校验（thermal-core，task-8 后） | ✅ 通过：整包 / 流式（11 种块长）/ 第三方 Python 实现 三方一致；篡改、截断被拒 | §2.9 |
| 控制器镜像校验去重（task-9） | ✅ 已去重（`ImageVerifier` 删除，改用 `thermal_core::ota::ImageValidator`），无 radio 构建 exit=0 | §7 |
| 带 `radio` 构建（task-7） | ✅ **第二轮已复验通过**：exit=0、0 warning、ELF 14,143,144 B、镜像 849,952 B | §8.2、§8.3 |
| 第二轮（最终冻结修订）全部检查 | ✅ 见 §8（120/120 测试、两构建 0 warning、两种镜像、无线审计、P-1 定论） | §8 |

**剩余未决**：`--features radio` 构建与 `on_boot` 复用已在第二轮（§8）复验通过。
当前仍存在的是文档/产物类小问题（N-1…N-5，见 §8.9）与真机未验证项（§4、§8.10），
**没有阻塞级缺陷**。所有结论绑定到报告中记录的修订哈希（§6、§8 开头）。

---

## 1. 环境

命令（工作目录 `C:\Users\77077\Desktop\温控\firmware`，未设置任何环境变量）：

```powershell
rustc --version; cargo --version; espflash --version; rustup target list --installed
cargo metadata --no-deps --format-version 1
```

原始输出摘要：

```text
rustc 1.100.1 (20ddd0171 2026-11-25)
cargo 1.100.1 (3acc79c0b 2026-11-05)
espflash 4.4.0
riscv32imc-unknown-none-elf
x86_64-pc-windows-gnu
target_directory: "C:\\Users\\77077\\Desktop\\温控\\firmware\\../../../thermal-fw-target"
workspace_root:   "C:\\Users\\77077\\Desktop\\温控\\firmware"
```

- `firmware/../../../thermal-fw-target` = `C:\Users\77077\thermal-fw-target`（与 `firmware/README.md` 一致），
- `cargo test` 的实际产物路径打印为 `../../../thermal-fw-target\debug\...`，与该 target-dir 一致 ✅
- 结论：环境与任务给出的"已验证事实"完全吻合。

---

## 2. 逐项检查

### 2.1 主机测试 `cargo test -p thermal-core`

#### 2.1.1 快照 A（00:46，全绿）

```powershell
cargo test -p thermal-core
```

原始输出摘要（逐套件）：

```text
unittests src\lib.rs .................. 0 passed; 0 failed
tests\config.rs    18 passed; 0 failed
tests\control.rs   11 passed; 0 failed
tests\curve.rs      7 passed; 0 failed
tests\ntc.rs        9 passed; 0 failed
tests\ota.rs       16 passed; 0 failed
tests\protocol.rs  19 passed; 0 failed
tests\status.rs    11 passed; 0 failed
tests\store.rs      6 passed; 0 failed
Doc-tests thermal_core ................ 0 passed; 0 failed
```

合计 **97 passed / 0 failed**（每次均为 `test result: ok`）。

#### 2.1.2 抽查：测试是否真的在断言文档数值（≥3 项，逐条给出断言值 + 行号）

以下 5 项都用**实际运行结果**（快照 A 全绿）背书，不是"读代码觉得对"。

1. **NTC 标称表（`Rev I 固件交接.md:57-64` 的 0.507/0.982/1.701/2.050 V）**
   `thermal-core/tests/ntc.rs:20` `nominal_table_vs_3_300_v()` 内联表
   `[(90.0,0.507),(60.0,0.982),(25.0,1.701),(0.0,2.050)]`，断言
   `volts_from_celsius(c, 3.300)` 与表值差 `< 0.002` V，反向换算差 `< 1.0` °C。
   即：断言的确实是交接文档那张表的数字，不是自造数字。
2. **0.05 V 短路 / 0.67·Vs 断线门限** `tests/ntc.rs:11` `constants_match_handover_document()`
   断言 `SHORT_VOLTS_MAX == 0.05`、`OPEN_VOLTS_RATIO == 0.67`、`DEFAULT_OVER_TEMP_C == 90.0`；
   `tests/ntc.rs:43-58` 断言 `V=0.05` 判短路、`V=0.67*3.3=2.211` 与文档断线读数 `2.245` 判开路。
   实现对齐：`thermal-core/src/ntc.rs:63-68`（`<=` 与 `>=`，与文档"V ≤ 0.05 为短路、V ≥ 0.67×Vs 为开路"同号）。
3. **20 字节分帧 / 0x01..0x05 / UART 三种应答**
   `tests/protocol.rs:15` `contract_constants()` 断言 `WRITE_START==0x01`、`WRITE_DATA==0x02`、
   `CMD_SNAPSHOT==0x03`、`READ_MORE==0x04`、`READ_LAST==0x05`、`ATT_WRITE_MAX==20`、`CHUNK_MAX==19`，
   并逐字断言 `"OK DOWNLOAD GPIO9=LOW RESET\r\n"` / `"ERR COMMAND\r\n"` / `"ERR EXECUTION\r\n"`
   （与 `protocol/README.md:105` 逐字相同）。
   `tests/protocol.rs:64` 还断言 19 字节数据 + 1 字节类型 = 20（`frame.len() == ATT_WRITE_MAX`）。
4. **镜像上限 1,966,080** `tests/ota.rs` 断言 `OTA_IMAGE_MAX_BYTES == 1_966_080`（快照 A 第 50 行附近；
   快照 B 移到第 298 行），并在 `rejects_oversized_images` 里用 `MAX+1` 字节确认被拒。
   实现常量：`thermal-core/src/lib.rs:35`。
5. **令牌 TTL 300 s / 一次性** `tests/ota.rs` `token_starts_unauthorized()` 断言 `TOKEN_TTL_SECS == 300`；
   `token_five_minute_window()` 断言 `is_active(t+299)==true`、`is_active(t+300)==false`；
   `token_is_single_use()` 断言第二次 `consume` 返回 `AlreadyUsed`。
   实现常量：`thermal-core/src/ota.rs:32`。

额外证据（协议示例的对象形状）：
`tests/common/mod.rs` 的 `CONFIG_EXAMPLE` / `STATUS_EXAMPLE` 与 `protocol/README.md` 的
「配置对象」「状态对象」代码块**语义完全相同**（用独立 Python 脚本做 `json.loads` 后
`sort_keys` 归一化比较，见 §2.9 输出末两行：`json_semantic_equal=True`；字节差异仅 1 个字符的
块尾换行）。因此"配置/状态示例一致"这条不是靠作者自造夹具。

#### 2.1.3 快照 B（00:48，task-8 编辑中间态，未通过）

```powershell
cargo test -p thermal-core
```

```text
config 18 passed / control 11 passed / curve 7 passed / ntc 9 passed
tests\ota.rs: test result: FAILED. 16 passed; 11 failed
error: test failed, to rerun pass `-p thermal-core --test ota`
```

失败用例（原文摘录）：

```text
test checksum_ignores_image_and_segment_headers ... FAILED
test multi_segment_and_padded_images_are_accepted ... FAILED
test rejects_bad_checksum_or_hash ... FAILED
test rejects_oversized_images ... FAILED
test streaming_validator_is_chunk_size_independent ... FAILED
test real_image_streaming_respects_max_len ... FAILED
test real_image_streaming_matches_bulk ... FAILED
test valid_synthetic_image_is_accepted ... FAILED
test real_image_truncation_error_kinds ... FAILED
test real_image_with_trailing_partition_padding_is_accepted ... FAILED
test real_image_single_byte_tampering_is_rejected ... FAILED
thread '...' panicked at thermal-core\tests\ota.rs:30:9:
assertion `left == right` failed: 分片 1 的流式结果与整包不一致
```

说明（避免误读）：这个快照的 `thermal-core` **库可编译**（见 §2.2 构建成功），失败集中在
`tests/ota.rs` 的**测试自身/流式校验**断言上。当时 `thermal-core/src/ota.rs` 与
`tests/ota.rs` 的 mtime 分别是 `00:48:28` / `00:48:32`，正处于 task-8 的持续写入中间态。
同一时段我还两次撞上"写了一半"的编译错误（`E0594/E0596`，`ota.rs:291 self.error.take()`；
`E0308`，`ota.rs:245 push_byte(&u8)`），随后同一份代码构建成功。
**因此本快照不作为最终结论**。task-8 于 00:52 前后标记 completed 后，同一批文件停止变动，
复验见 §2.1.4。

#### 2.1.4 快照 C（task-8 完成后复验，全绿）

```powershell
cargo test -p thermal-core        # exit=0
```

```text
unittests src\lib.rs .................. 0 passed; 0 failed
tests\config.rs    18 passed; 0 failed
tests\control.rs   11 passed; 0 failed
tests\curve.rs      7 passed; 0 failed
tests\ntc.rs        9 passed; 0 failed
tests\ota.rs       27 passed; 0 failed      ← 从 16 增至 27（新增真实镜像夹具测试）
tests\protocol.rs  19 passed; 0 failed
tests\status.rs    11 passed; 0 failed
tests\store.rs      6 passed; 0 failed
```

合计 **108 passed / 0 failed**，`exit=0` ✅。
测试夹具 `firmware/thermal-core/tests/data/esp_app_c3.bin`（139,728 B）与**当时**仓库内的
`firmware/thermal-controller.bin` SHA-256 完全相同（`EAC8C3DB…4450`），
即新增的 OTA 测试用的确实是真实 ESP-IDF 镜像，不是合成样本。
（00:59:12 仓库里的 .bin 被重新生成，两者不再相同，见 P-2 与 §2.9 末段。）

#### 2.1.5 快照 D（task-10/task-11 落地后，最终复验，全绿）

task-10（`UploadToken::verify`）与 task-11（新增 `thermal-core/src/boot.rs`）落地后重跑：

```text
running 9 tests   (tests\boot.rs, 新增)
running 18 tests  (tests\config.rs)
running 11 tests  (tests\control.rs)
running 7 tests   (tests\curve.rs)
running 9 tests   (tests\ntc.rs)
running 30 tests  (tests\ota.rs)     ← 27 → 30（令牌 verify 等新增用例）
running 19 tests  (tests\protocol.rs)
running 11 tests  (tests\status.rs)
running 6 tests   (tests\store.rs)
全部 test result: ok
```

合计 **120 passed / 0 failed**，`cargo test -p thermal-core` **exit=0** ✅；
`cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf` 同时 **exit=0** ✅。
修订哈希（快照 D）：`thermal-core/src/ota.rs` = `013365B9E07F5B632A418372C7550B00A1E6EEE8C032DDBFCFA14D2F6F292E91`；
`thermal-core/src/boot.rs` = `977AC08AFA790DB53B17A4F4EEE69FFA151C46969E2008386EFFA43567FF9CD3`。

### 2.2 目标构建

```powershell
cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf
```

```text
Finished `release` profile [optimized + debuginfo] target(s) in 4.17s   (exit=0, 00:47)
Finished `release` profile [optimized + debuginfo] target(s) in 3.98s   (exit=0, 00:48)
```

ELF：`C:\Users\77077\thermal-fw-target\riscv32imc-unknown-none-elf\release\thermal-controller`，
2,544,164 字节（00:47:02）。

未加 `--features radio` 的默认构建 ✅ 成功；带 `radio` 的构建本次未跑（见 §5 未验证项）。

过程记录（如实报告）：00:46:4x 的一次构建**失败**，报 `E0594/E0596 cannot assign to self.error`
（`thermal-core\src\ota.rs:291`），原因是该文件当时被并发写到一半；下一次构建即成功。
这不是缺陷，是任务并发写入造成的瞬时状态。

### 2.3 依赖版本

```powershell
cargo tree -p thermal-controller
cargo tree -p thermal-controller -e features
```

```text
├── esp-alloc v0.11.0
├── esp-bootloader-esp-idf v0.6.0
├── esp-hal v1.2.3 (*)
│       ├── esp-hal feature "esp32c3"
│       └── esp-hal feature "unstable"
```

结论 ✅：`esp-hal 1.2.3`（`Cargo.toml` 声明 `^1.2.0`）、`esp32c3` feature 生效；
`esp-hal` 由 `esp-bootloader-esp-idf` 与顶层同时引入，版本唯一（`(*)` 表示已去重）。

### 2.4 分区表

```powershell
espflash partition-table "C:\Users\77077\Desktop\温控\firmware\partitions.csv"
```

espflash 4.4.0 解析结果（原样）：

```text
nvs      data nvs       0x9000   0x6000 (24KiB)
otadata  data ota       0xf000   0x2000 (8KiB)
phy_init data phy       0x11000  0x1000 (4KiB)
ota_0    app  ota_0     0x20000  0x1e0000 (1920KiB)
ota_1    app  ota_1     0x200000 0x1e0000 (1920KiB)
storage  data undefined 0x3e0000 0x20000 (128KiB)
```

自查算术（脚本输出）：

```text
name=nvs       off=0x009000 size=0x006000 end=0x00F000 align4k=True align64k=False gap_before=36864
name=otadata   off=0x00F000 size=0x002000 end=0x011000 align4k=True align64k=False gap_before=0
name=phy_init  off=0x011000 size=0x001000 end=0x012000 align4k=True align64k=False gap_before=0
name=ota_0     off=0x020000 size=0x1E0000 end=0x200000 align4k=True align64k=True  gap_before=57344
name=ota_1     off=0x200000 size=0x1E0000 end=0x3E0000 align4k=True align64k=True  gap_before=0
name=storage   off=0x3E0000 size=0x020000 end=0x400000 align4k=True align64k=True  gap_before=0
total_end=0x400000 (4MiB=0x400000)
```

结论 ✅（并说明任务里"偏移连续"的确切含义）：

- 无重叠；`0x20000+0x1E0000 == 0x200000`、`0x200000+0x1E0000 == 0x3E0000`、`0x3E0000+0x20000 == 0x400000`，**正好落在 4 MiB 末尾**；
- 两个 app 槽各 `0x1E0000` = **1,966,080 字节**，与 `OTA_IMAGE_MAX_BYTES` 一致；
- 所有偏移 `0x1000` 对齐；app 槽偏移 `0x20000`/`0x200000` 均 `0x10000` 对齐 ✅；
- **两处空洞（非缺陷，需知悉）**：分区表前 0x0000–0x9000（bootloader + 分区表 + 保留，36 KiB），
  以及 `phy_init` 结束 `0x12000` 到 `ota_0` 起始 `0x20000`（56 KiB，app 槽必须 64 KiB 对齐所致）。
  如果验收标准严格理解为"逐分区首尾相接"，这两处会判不符；从 ESP-IDF 语义看是正常的。

### 2.5 镜像大小与 esp_app_desc

```powershell
espflash save-image --chip esp32c3 --partition-table partitions.csv `
  C:\Users\77077\thermal-fw-target\riscv32imc-unknown-none-elf\release\thermal-controller `
  $env:TEMP\tc-image.bin
```

```text
Chip type:         esp32c3
Merge:             false
Skip padding:      false
App/part. size:    139,728/1,966,080 bytes, 7.11%
Image successfully saved!
```

- `Merge: false` ⇒ 这是**纯 app 镜像**（不是 bootloader+分区表+app 的合并镜像），
  与 OTA 上传"原始 ESP-IDF app 镜像"的语义一致；
- 大小 139,728 ≤ **1,966,080** ✅，占用 7.11%；
- 镜像头部：`e9 05 02 20 72 00 01 42 ...` ⇒ magic `0xE9`、段数 5、entry `0x42010072`；
- **esp_app_desc 存在**：在偏移 **32** 找到 magic `0xABCD5432`，读出
  `version='1.0.0'`、`project_name='thermal-controller'`、`secure_version=0`、`idf_ver='0.0.0'`。
  （`idf_ver='0.0.0'` 见 §3 观察项 O-3。）

### 2.6 协议一致性（`protocol/README.md` ↔ 实现）

逐条比对（"读码"与"运行验证"分开标注）：

| 协议要求（行号） | 实现位置 | 证据类型 | 结论 |
| --- | --- | --- | --- |
| 服务 UUID `a34f0000-…`，四特征 `…0001..0004`（:7-12） | `radio/ble.rs:27-35, 215-250` | 读码 | ✅ 逐字符相同 |
| 四特征全部要求加密 + bonding（:7） | `ble.rs:213,222,230,239,247`（`permissions(encrypted)`）+ `ble.rs:404-407`（Just Works，拒绝 legacy pairing） | 读码 | ✅ |
| CONFIG 读写 ≤4096 / WIFI 写 ≤256 / STATUS 读写 ≤1024 / CONTROL 写 ≤256（:9-12） | `lib.rs:31-34` + `ble.rs:223,231,240,248`（`HeaplessString::<N>`）+ `ble.rs:89` | 读码 | ✅ |
| STATUS 只接受单字节 `0x03`，拒绝其他写入（:11） | `protocol.rs:163-175` `check_snapshot`；`ble.rs:307-316`（Status 收到 JSON → Err，只有 Config/Status 可建快照） | 读码 + 运行（`snapshot_command_is_single_byte_only`、独立夹具 `snapshot_single_byte_only` PASS） | ✅ |
| 不使用 GATT 通知（:11） | `ble.rs:214`（无 notify/indicate ⇒ 无 CCCD） | 读码 | ✅ |
| CONTROL 两种对象 + 未知字段/版本/缺失/多余整体拒绝（:16-27） | `protocol.rs:279-306`（`deny_unknown_fields`） | 读码 + 运行（`control_rejects_invalid_objects` 14 例、独立夹具 PASS） | ✅ |
| `rename` 名称 1..24 Unicode 字符且 ≤96 UTF-8 字节（:25,60） | `protocol.rs:291-295` / `config.rs:167-170` 只查字符数 | 读码 | ✅ 等效：24 字符 × 最多 4 字节 = 96 字节，字节上限不可能被单独违反 |
| `ota.authorize` 令牌只经 STATUS 的 `ota.uploadToken` 返回（:26） | `app.rs:129`（`report.ota_upload_token = self.upload_token`） | 读码 | ✅ 配置读回中无该字段（`config.rs` 结构体无 token） |
| 写分帧 `0x01+u16LE` / `0x02+1..19`，单片 ≤20，总长精确相等（:33） | `protocol.rs:14-26, 87-154` | 读码 + 运行（`write_assembler_*` 8 个用例 + 独立夹具 3 例 PASS） | ✅ |
| 读分帧 `0x04`/`0x05` + 1..19（:34） | `protocol.rs:180-199` | 读码 + 运行（`read_framing_splits_at_19_bytes` 等） | ✅ |
| 配置对象字段/默认值/校验规则（:40-62） | `config.rs:82-267` | 读码 + 运行（`defaults_match_protocol_example` 等 18 例） | ✅ 见 §2.1.2 夹具与文档语义相同 |
| `two_wire` / `three_wire` 由 EN 斩波调速、4 线走第 4 脚控制脚（protocol/README.md `mode` 表） | `channel.rs`（`ChannelPlan`/`fan_en_duty_percent`）、`control.rs:175-184`（`pwm_active=false`）、`app.rs:329-385` | 读码 + 运行（`two_wire_group_only_chops_the_shared_en`、`channel` 8 例、`rejects_chopped_fans_that_are_not_in_the_same_group`） | ✅ 斩波波形需上板示波器确认（§4） |
| 状态对象字段、`temperatureC` 不可用为 `null`（:66-83） | `status.rs:113-142` + `num.rs` | 读码 + 运行（`report_matches_protocol_example` 等 11 例） | ✅ |
| 故障字符串四种（:83） | `control.rs:28-43` 顺序 `ntc_short/ntc_open/adc_error/over_temperature` | 读码 + 运行（`faults_render_as_string_array`） | ✅ |
| 故障/超温必须本地蜂鸣 + 风扇全速，不依赖网络（:83） | `app.rs:193-205, 269-270`（`alarm = faults.any() \|\| hardware_fault`）、`control.rs:87-96`（风扇组 100%） | 读码 | ✅（本机无硬件，见 §4） |
| 令牌 TTL 300 s、只能成功使用一次（:87） | `ota.rs:32, 459-480` | 读码 + 运行（4 个令牌用例 + 独立夹具 `expired_and_single_use_token` PASS） | ✅ |
| `POST /api/v1/ota` + `Authorization: Bearer <token>`（:87） | `http.rs:24, 372-382`（方案名大小写不敏感） | 读码 | ✅ |
| 镜像最大 1,966,080（:87） | `lib.rs:35` + `http.rs:164-165`（> 上限 → 413） | 读码 + 运行（`rejects_oversized_images`、独立夹具 `oversize_image_rejected` PASS） | ✅ |
| 状态码 200/400/401/404/405/413/500（:91-99） | `http.rs:29-41, 153-172, 179-182, 230-244`（+ `:294-297` 原因短语，无 3xx、无 TLS） | 读码 | ✅ |
| 失败不留可启动半写入槽（:101） | `http.rs:178, 282-284` `fail()` → `abort()`；`ota.rs:251` `Session::abort` | 读码 | ✅ |
| 写 inactive 槽 + 镜像校验后切槽（:87） | `ota.rs:5`（`OtaUpdater::next_partition` 选非当前槽）、`ota.rs:228-250` `commit` | 读码 | ✅ |
| 首启自检 + 失败回滚（:87） | `main.rs:189-200`（`ota::on_boot(flash, self_check_ok)`，`RolledBack`/`Confirmed`） | 读码 | ✅ |
| UART0 115200 8N1、ASCII 行、CR/LF/CRLF、空行忽略（:105） | `hw/uart.rs:43`（`Config::default()` = 115200 8N1）、`uart.rs:90-114` 行状态机、`protocol.rs:217-241` | 读码 + 运行（`uart_line_parsing`/`uart_line_rejects_invalid_lines` 12 例 + 独立夹具 PASS） | ✅ |
| 三种应答文本逐字（:105） | `protocol.rs:244-248` + `main.rs:264-292` | 读码 + 运行（`contract_constants`） | ✅ |
| ROM 下载只走 UART0，无手机 BLE 下载入口（:12） | `ble.rs` 无任何 DOWNLOAD/擦写路径；`main.rs:268-287` 仅 UART 行触发 | 读码 | ✅ |
| Wi-Fi 凭据不得回显到状态/日志/配置读回（:10） | `status.rs:166-170`（只 `connected`/`ipv4`）；CONFIG 读回只走 `DeviceConfig` | 读码 | ✅ |

**未发现实现与协议的功能性冲突。**

### 2.7 引脚一致性（`Rev I 固件交接.md:26-40` ↔ 实现）

| 功能（交接文档） | 文档 GPIO | 实现位置 | INTERFACES.md §1 | 结论 |
| --- | --- | --- | --- | --- |
| 风扇 A 测速 | GPIO0 | `main.rs:184` 第 1 参数 / `tach.rs:100` | GPIO0 | ✅ |
| 水泵测速 | GPIO1 | `main.rs:184` 第 3 参数 / `tach.rs:100` | GPIO1 | ✅ |
| NTC 采样 ADC1_CH3 | GPIO3 | `main.rs:187`、`hw/ntc.rs:22,41,44`（ADC1/GPIO3） | GPIO3 | ✅ |
| 风扇 A PWM | GPIO4 | `main.rs:157` / `hw/pwm.rs:1,85` | GPIO4 | ✅ |
| 水泵电源 PUMP_EN | GPIO5 | `main.rs:96`（`Power::new` 第 1 参数）/ `power.rs:3` | GPIO5 | ✅ |
| 风扇电源 FAN_EN（J3+J6） | GPIO6 | `main.rs:96` 第 2 参数 / `power.rs:5` | GPIO6 | ✅ |
| 蜂鸣器 BEEP_EN（高有效） | GPIO7 | `main.rs:97` / `buzzer.rs:1,23,28`（`set_high()` 开） | GPIO7 | ✅ |
| 烧录模式 BOOT | GPIO9 | `main.rs:211, 269-272`（仅 DOWNLOAD 时拉低） | GPIO9 | ✅ |
| 风扇 B 测速 | GPIO10 | `main.rs:184` 第 2 参数 | GPIO10 | ✅ |
| 风扇 B PWM | GPIO18 | `main.rs:158` / `pwm.rs:1` | GPIO18 | ✅ |
| 水泵 PWM | GPIO19 | `main.rs:159` / `pwm.rs:1` | GPIO19 | ✅ |
| UART0 RX | GPIO20 | `main.rs:103`（`Console::new(uart, rx, tx)`）/ `uart.rs:1` | GPIO20 RX | ✅ |
| UART0 TX | GPIO21 | `main.rs:103` / `uart.rs:1` | GPIO21 TX | ✅ |

补充一致性：

- 上电顺序 ✅ `main.rs:95-99` 先 `Power::new(GPIO5,GPIO6)` + `Buzzer::new(GPIO7)` + `all_off()/off()`，
  再 `main.rs:155` 配置 PWM；`pwm.rs:54-55,118` 初始化后各口释放（`dutyPercent=100`）。
- 反相开漏语义 ✅ `INTERFACES.md:25` = `pwm.rs:8-13,188-209`（`ledc_high_percent = 100 - dutyPercent`，非有限值按 0 = 一直拉低，故障安全方向）。
- 测速"每脉冲只计一个边沿" ✅ `tach.rs:152` `Event::FallingEdge`，窗口默认见 `tach.rs:112`（1000 ms，与 `INTERFACES.md:326` 一致）；带上拉 `tach.rs:151`。
- 交接文档 `:42`「上电先保持 GPIO5/GPIO6 为低、蜂鸣器关闭；GPIO18/GPIO19 分配给 PWM，控制台用 UART0」✅ 全部满足。

### 2.8 恶意/边界输入（独立夹具，14 项）

夹具：`C:\Users\77077\thermal-verify`（`Cargo.toml` 以路径依赖挂 `thermal-core`，**不改仓库**）。
每项包在 `std::panic::catch_unwind` 里，出现 panic 会打印 `PANIC` 并计为失败。

```powershell
cargo run --quiet -- boundary <真实镜像>
```

```text
PASS  oversize_declared_length_4097            # 0x01 声明 4097 > CONFIG 4096 → TooLong
PASS  huge_json_body_100k                      # 100 KB 垃圾 JSON 解析不 panic，返回 Err
PASS  unknown_top_level_field                  # 配置顶层未知字段整体拒绝
PASS  control_unknown_fields_and_op            # CONTROL 多余字段 / 未知 op 拒绝
PASS  out_of_order_fragments                   # 未 0x01 先 0x02 → NotStarted；超发 → LengthMismatch
PASS  snapshot_single_byte_only                # 0x03 单字节才接受；0x03+0x00、0x04 拒绝
PASS  read_frame_out_of_range                  # offset 越界返回 None，不 panic
PASS  uart_rejects_anything_but_download       # 小写/前导空格/非 ASCII 拒绝，空行 Empty
PASS  wifi_credentials_rejections              # 33 字节 SSID / 未知字段 / >256 B 拒绝
PASS  non_espidf_images_rejected               # 全 0、全 FF、纯文本、空 均拒绝
PASS  oversize_image_rejected                  # 1,966,081 字节拒绝
PASS  expired_and_single_use_token             # t+300 Expired；成功一次后第二次拒绝
PASS  real_image_accepted                      # 真实镜像 whole 与 stream 均 Ok
PASS  real_image_tamper_and_truncate_rejected  # 篡改/截断均拒绝
BOUNDARY SUMMARY: ALL PASS
```

真实镜像的篡改/截断细节：

```text
tamper[33]^=1        -> Err(BadChecksum)
truncate(50%)        -> Err(SegmentOverrun)
truncate(24B)        -> Err(SegmentOverrun)
append 64B padding   -> Ok(..., length=139728)     # 尾部填充被接受（与 espflash/分区填充一致）
segment_count=17     -> Err(BadSegmentCount)
```

### 2.9 真实镜像 OTA 校验（thermal-core 侧：**已复验通过**）

三项互相独立的证据（task-8 完成后的冻结修订上重跑）：

**（a）`thermal-core` 整包 + 流式，逐块长度扫描**（独立夹具；对象 = task-8 提供的真实镜像夹具）

```text
file=...\thermal-core\tests\data\esp_app_c3.bin len=139728 bulk=Ok(segments=5, entry=0x42010072, length=139728)
  chunk=     1 stream=Ok(segments=5, entry=0x42010072, length=139728) SAME
  chunk=     2 SAME   chunk=     3 SAME   chunk=     7 SAME   chunk=    13 SAME
  chunk=    19 SAME   chunk=    23 SAME   chunk=    64 SAME   chunk=   255 SAME
  chunk=  4096 SAME   chunk= 65536 SAME
SWEEP SUMMARY: all chunk sizes agree with bulk
```

**（b）与 espflash 新生成的镜像一致**（`$env:TEMP\tc-image.bin`）

```text
...thermal-controller.bin : len=139728 whole=Ok(segments=5, entry=0x42010072, length=139728) stream=Ok(同)
...tc-image.bin           : len=139728 whole=Ok(segments=5, entry=0x42010072, length=139728) stream=Ok(同)
```

**（c）完全独立的 Python 实现**（按 ESP-IDF 格式重写，不看 `thermal-core` 代码；`check_docs.py`）

```text
independent validator ...\firmware\thermal-controller.bin: len=139728 -> Ok(segments=5, entry=0x42010072, length=139728)
  tamper[33]^=1 -> BadChecksum
  truncate(50%) -> SegmentOverrun
  image max check: 139728 <= 1966080 = True
独立脚本另确认：CONFIG_EXAMPLE / STATUS_EXAMPLE 与 protocol/README.md 示例 json_semantic_equal=True
```

**结论（thermal-core 侧，task-8 完成后）**："真实镜像曾被误判 `BadChecksum`"的现象**已消除** ——
整包、流式（1..65536 任意块长）、第三方 Python 实现三者对同一份真实镜像给出同一结论
`Ok(segments=5, entry=0x42010072, length=139728)`；任意 1 字节篡改 → `BadChecksum`，
50%/仅头部截断 → `SegmentOverrun`，段数 17 → `BadSegmentCount`，1,966,081 B → `TooLong`。
同时 `tests/ota.rs` 27 个用例全绿（§2.1.4）。

**仍待复验**：`--features radio` 的构建（task-7），见 §7；控制器 `on_boot` 改为复用
`thermal_core::boot::decide`（task-12）在本次验证期间仍在写入，见 §7 备注。

**（d）仓库里的镜像在验证期间被重新生成**（00:59:12）

```text
旧：firmware\thermal-controller.bin  139,728 B  sha256 EAC8C3DB…4450（= tests/data/esp_app_c3.bin）
新：firmware\thermal-controller.bin  139,696 B  sha256 8F592A9DC3D74F0D9EBC4948104C0A15C1FA989324CC9688BFE53777510E171A
```

对新产物复跑独立夹具（thermal-core + 我自己的 Python 实现，两者结论一致）：

```text
thermal-controller.bin (139,696): whole=Ok(segments=5, entry=0x42010072, length=139696) stream=Ok(同)
  sweep: chunk=1..65536 全部 SAME
  tamper[33]^=1 -> BadChecksum ; truncate(50%) -> SegmentOverrun ; segment_count=17 -> BadSegmentCount
independent validator: len=139696 -> Ok(segments=5, entry=0x42010072, length=139696)
tests/data/esp_app_c3.bin (139,728): whole=Ok(length=139728)  （旧镜像，仍是合法镜像）
```

即：**新旧两份真实镜像都能被正确接受**，说明校验实现不是对着某一份样本"调参"出来的。

---

## 3. 问题清单（含严重度与复现）

> 说明：§3 只列**当前可复现**的问题/观察项。task-8/task-9 编辑中间态（§2.1.3）不在此列，
> 单独在 P-6 说明，避免与最终缺陷混淆。

### P-1【中】`Vs`（供电基准）没有"实测"路径，与交接文档/接口契约表述不符

- 证据：
  - `Rev I 固件交接.md:49`：「ADC 输入使用校准后的电压 `V`，测算基准 `Vs` 为**实测的 3.3 V 电源轨**。」
  - `firmware/INTERFACES.md:325`：`src/hw/ntc.rs  ADC1_CH3 采样、Vref/曲线校准、Vs 实测`。
  - 实现：`main.rs:187` `Ntc::new(ADC1, GPIO3, config.ntc_supply_mv)`；
    `hw/ntc.rs:35,49,55-57` 只保存/返回配置值；全仓 grep `supply_mv|supply_volts` 只有
    `main.rs:187`、`app.rs:188`、`hw/ntc.rs` 三处，**没有任何测量或写回 `ntcSupplyMv` 的代码**。
- 影响：3.3 V 轨实际偏离配置值时，误差**线性进入**全部温度换算（`Rp = 4700·V/(Vs−V)`）。
  例如轨电压实际 3.2 V 而配置 3300 mV，25 °C 附近读数偏差约 3% ⇒ 温度偏差约 0.7 °C；
  若轨道漂移到 3.4 V，误差方向相反。故障门限（0.67·Vs）也随之偏移 ±。
- 复现：`grep -n "supply_mv\|supply_volts" firmware/thermal-controller/src -r`；
  对照 `Rev I 固件交接.md:49`。
- 哪一边更符合设计文档：**文档侧**（"实测"）。但 `protocol/README.md:45` 又把 `ntcSupplyMv`
  定义为可配置字段（2500..3600，`config.rs:179`），两种说法本身存在张力。
- 建议（由 owner 决定，我不改码）：要么在首启/自检时用 ADC 内部基准或出厂标定写回
  `ntcSupplyMv`，要么把 `INTERFACES.md` 的"Vs 实测"改为"Vs 由配置提供，上板时实测写入"，
  并在 `README.md` 写明标定步骤。当前"能用但未被文档承认"。

### P-2【低】仓库内 `firmware/thermal-controller.bin` 与"源码重新构建"的产物不一致（验证期间已被重新生成）

- 证据（时间序）：
  - 验证开始时 `firmware/thermal-controller.bin`：139,728 B，
    `sha256=eac8c3db236ca1d44f6035b38632b61de4166d94eccbd722b7f1861c787e4450`；
  - 同一命令（`espflash save-image --chip esp32c3 --partition-table partitions.csv`）从当时源码重新生成到
    `$env:TEMP`：也是 139,728 B，但 `sha256=1114054f7311e3c1723ee7228c11a2bed023ca45641e908c19ca2438808f3787`
    ⇒ 当时的仓库产物**不是**当前源码的构建结果（首 16 字节相同：`e9 05 02 20 72 00 01 42 ee …`）；
  - **00:59:12 该文件被（其他 agent）重新生成**：139,696 B，
    `sha256=8f592a9dc3d74f0d9ebc4948104c0a15c1fa989324cc9688bfe53777510e171a`。
    我用独立夹具确认新产物是**合法**镜像：`whole=Ok(segments=5, entry=0x42010072, length=139696)`、
    11 种块长流式结论一致、篡改→`BadChecksum`、截断→`SegmentOverrun`（§2.9(d)）。
- 影响：
  - 修复前的产物与源码不对应，若拿它做 OTA 冒烟/对账会得到误导性结论；
  - 现在仓库产物已是新的合法镜像，但**OTA 测试夹具** `thermal-core/tests/data/esp_app_c3.bin`
    仍是旧构建（139,728 B，`EAC8C3DB…`），二者不同。夹具作为"冻结样本"是可接受的，
    但不应被误读为"当前固件"。
- 复现：`espflash save-image … <out>` 后比对 `sha256`；`Get-FileHash` 比对 .bin 与 tests/data 夹具。
- 建议：在 `firmware/README.md` 注明 `thermal-controller.bin` 是构建产物、以源码为准，
  并注明 `tests/data/esp_app_c3.bin` 是有意冻结的镜像样本（不必随每次重编译更新）。

### P-3【观察】`esp_app_desc.idf_ver = "0.0.0"`

- 证据：镜像偏移 32 处 `esp_app_desc` magic `0xABCD5432`，`version='1.0.0'`、
  `project_name='thermal-controller'`、`idf_ver='0.0.0'`（esp-hal 无 ESP-IDF 版本）。
- 影响：我在固件里没有找到任何读取/校验 `idf_ver` 的路径，故不影响 OTA 判定；
  仅作为镜像元数据事实记录（如果将来引入 ESP-IDF 侧工具比对，可能需要注意）。

### P-4【低】失败的上传会消耗一次性令牌（400/500 之后必须重新 `ota.authorize`）

- 证据：`http.rs:156-176` 先 `self.token.consume(&token, now)`（成功即置 `used=true`，
  `ota.rs:477-478`），**之后**才 `update.begin(length)`（:179）与镜像校验（:230）；
  任何失败路径都会让手机拿到 400/401/500，而令牌已不可用。
- 与协议的关系：`protocol/README.md:87` 说"令牌有效期 5 分钟、**只能成功使用一次**"。
  实现是"最多成功一次"（更严格）。**不构成功能性冲突**，但手机端如果按"失败可重试同一令牌"
  实现，会在第一次失败后一直拿 401（"已使用"）。
- 建议：手机端明确"任何上传失败后重新 `ota.authorize`"；或固件在 400（镜像不合法）时
  不消耗令牌。由 lead 决定语义归属。

### P-5【过程/历史】旧 OTA 测试夹具与旧实现"自洽但都错"，导致真实镜像缺陷长期不被测试发现

- 证据：快照 A 之前的 `tests/common/mod.rs` 用 `build_image()` 把校验字节紧跟在段数据之后
  （注释写着"正文 40 字节处为校验字节"），而 ESP-IDF 的校验字节位于 **16 字节对齐块的最后一个字节**
  （`thermal-core/src/ota.rs:16-24` 明确写出旧实现曾在此出错）。
- 当前状态：`tests/common/mod.rs` 已改为正确布局（00:47:00 版本，
  `:92 aligned = (unpadded + 1 + 15) & !15`、`:95 resize(aligned-1)`、`:96 push(checksum)`），
  并把**真实镜像**作为夹具提交进仓库：`firmware/thermal-core/tests/data/esp_app_c3.bin`
  （139,728 B，sha256 `EAC8C3DB…4450`，与 `firmware/thermal-controller.bin` 完全相同）；
  `tests/ota.rs` 用例数从 16 增至 **27**，快照 C 全绿（§2.1.4）。
  另注：`REAL_IMAGE_ALIGNED = 139_696` 与真实镜像 `139728 = 139696 + 32` 吻合。
- 价值：这说明"16 个 OTA 测试全绿"当时**不能**证明镜像格式正确。本报告因此额外用
  第三方实现 + 真实镜像 + 块长扫描复核（§2.9）。

### P-6【信息】并发写入造成的瞬时编译失败（非缺陷）

- 现象：00:46:4x `error[E0594]/[E0596]`（`ota.rs:291 self.error.take()`）、
  00:47:5x `error[E0308]`（`ota.rs:245 push_byte(&u8)`）。
- 判定：同一路径在数十秒后构建成功；`ota.rs` mtime 显示持续被写入。属 task-8 编辑中间态。
- 影响：任何人在此期间跑 CI 都可能得到假失败；建议收尾时做一次"冻结修订"的全量验证（本报告 §7 即是）。

---

## 4. 未验证项（需要真实硬件，本次无法验证）

1. **带无线 feature 的构建**：已执行（2026-12-10 00:54），**当前失败**：
   `cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf --features radio`
   → `error: linking with rust-lld failed: exit code: 1`，
   `rust-lld: error: undefined symbol: esp_rtos_semaphore_take / esp_rtos_semaphore_give /
   esp_rtos_queue_create / esp_rtos_current_task …`（共 59 warnings，含
   `enum OtaError is never used`、`constant HTTP_INTERNAL_ERROR is never used` 等，
   提示无线接线尚未完成）。属 task-7（"无线集成：main.rs 接线并使 --features radio 真实构建通过"，
   当前仍 pending）的范围；本次验证只如实记录，不代为修复。**无 radio 的构建正常（exit=0）。**
2. **实际烧录与启动**：`espflash flash` / 串口日志（`safe: PUMP_EN=0 FAN_EN=0`）、
   启动后配置读取、PWM 频率与占空比实测波形。
3. **反相开漏电平与驱动模式**：`hw/pwm.rs:52` 用 `DriveMode::PushPull`（注释说明若外部级需要
   高阻释放需改 `OpenDrain`）——只能上板测；否则可能出现"PWM 常拉低/常释放"。
4. **LEDC 频率可达性**：25 kHz 与泵频率下 `configure_timer` 的试配结果（`pwm.rs:215-236`）
   只是代码路径，未在芯片上确认；失败会走"负载断电 + 报警"。
5. **NTC 实测**：0.507/0.982/1.701/2.050/2.245 V 与 `Vs` 实轨、实际探头 R25/B 值的一致性；
   `Attenuation::_11dB`（≈0–2500 mV）是否能稳定覆盖 2.245 V 断线读数（`hw/ntc.rs:12-13`）。
6. **测速**：GPIO 边沿中断计数在真实 FG 波形下的抖动、`RPM = 60·count/(窗口秒数·PPR)` 实测精度。
7. **BLE**：加密/bonding 实际握手（Just Works）、20 字节分帧端到端（手机侧真实 MTU）、
   凭据不回显、重命名持久化。
8. **Wi-Fi + HTTP OTA 端到端**：真实上传 139,728 B 镜像、413/401/400/500 的实际返回、
   切槽后重启进入新分区、以及"首启自检失败 → 回滚"的真机演练。
9. **看门狗/长时运行**：温控 tick 与无线共存时是否阻塞本地温控（`INTERFACES.md:13`）。
10. **UART 救援**：`DOWNLOAD` 应答后是否真进入 ROM 下载模式（协议明确要求另行验证 ROM 握手，
    `protocol/README.md:105`）。

---

## 5. 建议的上板测试清单

按"先安全、后功能、再异常"排序：

1. 空载上电：确认 `safe: PUMP_EN=0 FAN_EN=0`、蜂鸣器不响；J5 串口 115200 8N1 有启动日志。
2. 量 3.3 V 轨与 GPIO5/6 电平（上电瞬时不得有高电平毛刺）；确认 `ntcSupplyMv` 写入实测值（P-1）。
3. NTC：接 10 kΩ 精密电阻 / 可调源，核对 0.507/0.982/1.701/2.050 V 对应 90/60/25/0 °C；
   拔线（≈2.245 V）与短接（0 V）分别触发 `ntc_open`/`ntc_short` + 蜂鸣 + 风扇全速。
4. 四线负载：量 GPIO4/18/19 波形与 J3.4/J6.4/J2.4 释放比例是否等于 `dutyPercent`
   （关键是**反相**关系）；确认 25 kHz；`dutyPercent=0` 时接口恒拉低、`=100` 恒释放。
5. 两线/三线负载：`two_wire` / `three_wire` 模式下 LEDC 通道改挂 EN 脚斩波（风扇 GPIO6、
   泵 GPIO5），第 4 脚不再驱动。用示波器量 J3.2/J6.2（或 J2.2）与 GND：频率必须等于
   `frequencyHz`、占空比必须等于 `dutyPercent`，`0` = 断电、`100` = 恒高；确认负载能在曲线
   最低占空比下起转。默认 25000 Hz 对 EN 斩波基本无效，先用 100–1000 Hz 验证。
6. 测速：单路逐一转，核对 RPM 与 PPR 设置；断 FG 时 `rpm=null`。
7. 超温演练：加热到 ≥90 °C（或临时下调 `overTempC`），确认蜂鸣 + 风扇全速 + STATUS
   `faults:["over_temperature"]`。
8. BLE：配对/绑定后读写 CONFIG/STATUS/CONTROL/WIFI；校验 20 字节分帧与 `0x03` 快照；
   尝试非加密连接必须失败；确认密码不出现在任何读回。
9. `ota.authorize` → 读 `ota.uploadToken` → `POST /api/v1/ota` 上传 139,728 B 镜像 →
   200，重启后 `firmwareVersion` 仍为 1.0.0 但运行在新槽（用 espflash 读 otadata 核对）。
10. OTA 负例：无令牌 / 过期令牌（等 5 分钟）/ 复用令牌 → 401；非镜像 → 400；
   1,966,081 B → 413；GET /api/v1/ota → 405/404；上传中断 → 槽不可启动、原槽照常启动。
11. 回滚演练：故意让新槽自检失败（例如临时让 PWM 初始化失败），确认回滚到上一槽。
12. UART 救援：`DOWNLOAD` → `OK DOWNLOAD GPIO9=LOW RESET`，随后用 3.3 V TTL（J5.2/J5.3，
    VCC 空置）确认 ROM 握手；发 `download`/`DOWNLOAD ` → `ERR COMMAND`；空行无应答。
13. 断网演练：断开 Wi-Fi/蓝牙，确认本地温控继续按曲线运行（`INTERFACES.md:13`）。

---

## 6. 复现本次验证所需的命令

```powershell
# 环境
cd C:\Users\77077\Desktop\温控\firmware
rustc --version; cargo --version; espflash --version

# 1) 主机测试
cargo test -p thermal-core

# 2) 目标构建 + 依赖
cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf
cargo tree -p thermal-controller

# 3) 分区表
espflash partition-table partitions.csv

# 4) 生成镜像并看大小/app_desc
espflash save-image --chip esp32c3 --partition-table partitions.csv `
  C:\Users\77077\thermal-fw-target\riscv32imc-unknown-none-elf\release\thermal-controller `
  $env:TEMP\tc-image.bin

# 5) 独立夹具（仓库外，不改仓库）
cd C:\Users\77077\thermal-verify
cargo run --quiet -- image   "C:\Users\77077\Desktop\温控\firmware\thermal-controller.bin" "$env:TEMP\tc-image.bin"
cargo run --quiet -- sweep   "C:\Users\77077\Desktop\温控\firmware\thermal-controller.bin"
cargo run --quiet -- tamper  "C:\Users\77077\Desktop\温控\firmware\thermal-controller.bin"
cargo run --quiet -- boundary "C:\Users\77077\Desktop\温控\firmware\thermal-controller.bin"
& "C:\Users\77077\.dsh\dsh-runtimes\dsh-primary-runtime\dependencies\python\python.exe" `
  C:\Users\77077\thermal-verify\check_docs.py "$env:TEMP\tc-image.bin"
```

被验证修订的快照（SHA-256，便于复现/追责）：

```text
--- 快照 A（00:46，task-8 前的全绿基线）---
--- 快照 B（00:48，编辑中间态，仅作记录）---
thermal-core\src\ota.rs          (00:48:28) 90E3619F98591C87AC8F0C7B886D3C9B0D9739CAF71A67767F61DFA82E594388
thermal-core\tests\ota.rs        (00:48:32) F2BB4519A34B373C2B76E3EAFEE6B30A5E3486EDEE7EBE43B3149842E33319ED
--- 快照 C（task-8 完成后复验；与快照 B 的源文件哈希相同，即 task-8 的最终版本）---
thermal-core\src\ota.rs                    90E3619F98591C87AC8F0C7B886D3C9B0D9739CAF71A67767F61DFA82E594388
thermal-core\tests\ota.rs                  F2BB4519A34B373C2B76E3EAFEE6B30A5E3486EDEE7EBE43B3149842E33319ED
thermal-core\tests\common\mod.rs           EA8C90207E4ED13A6F448D84C6FFF8ACE633D33DE0E96D9AB48606C2165935D3
thermal-core\src\protocol.rs               3C0C8042399E7D6FDE9BEBD14C4FDE96337187853D908750B5CC599C0EF8AF11
thermal-core\tests\data\esp_app_c3.bin     EAC8C3DB236CA1D44F6035B38632B61DE4166D94ECCBD722B7F1861C787E4450
firmware\thermal-controller.bin（当时）     EAC8C3DB236CA1D44F6035B38632B61DE4166D94ECCBD722B7F1861C787E4450  (与夹具同一份)
重新生成的镜像（$env:TEMP\tc-image.bin）     1114054F7311E3C1723EE7228C11A2BED023CA45641E908C19CA2438808F3787
--- 快照 D（task-10/task-11 后，最新复验）---
thermal-core\src\ota.rs                    013365B9E07F5B632A418372C7550B00A1E6EEE8C032DDBFCFA14D2F6F292E91
thermal-core\src\boot.rs                   977AC08AFA790DB53B17A4F4EEE69FFA151C46969E2008386EFFA43567FF9CD3
thermal-core\src\lib.rs                    61B7C7F3F04E42EE2B2684D75C8490C41C1068CB5A743D7C40BC429DEAEC80E9
firmware\thermal-controller.bin（00:59:12 重新生成，139,696 B） 8F592A9DC3D74F0D9EBC4948104C0A15C1FA989324CC9688BFE53777510E171A
```

⚠️ `thermal-core/src/ota.rs` 与 `tests/ota.rs` 在 00:46–00:48 期间被 task-8 持续修改，
快照 B 的第一次 `cargo test` 因此失败；task-8 完成后源文件哈希未再变化（快照 C 与 B 相同），
所以快照 C 的结论对该修订有效。此后 task-10/task-11 再次修改 thermal-core，已在快照 D 复验（§2.1.5）。
`firmware/thermal-controller.bin` 已在 00:59:12 被重新生成（见 P-2 与 §2.9(d)）。

---

## 7. 复验记录

> 状态：**本验证者负责的部分已全部完成**（task-8 / task-9 / task-10 / task-11 落地后均已复验）。
> 仍有两项由其他任务负责、在本次验证结束时尚未落地，已在表下如实列出（task-7 无线构建、task-12 on_boot 重构）。

| 复验项 | 命令 | 结果 | 时间 |
| --- | --- | --- | --- |
| 主机测试全绿（含 ota 27 例） | `cargo test -p thermal-core` | ✅ 108 passed / 0 failed，exit=0 | 2026-12-10 00:53 |
| 真实镜像接受（整包 + 流式 11 种块长） | `cargo run -- sweep firmware\thermal-core\tests\data\esp_app_c3.bin` | ✅ `all chunk sizes agree with bulk`；`Ok(segments=5, entry=0x42010072, length=139728)` | 00:53 |
| 篡改 / 截断被拒 | `cargo run -- tamper …` | ✅ `BadChecksum` / `SegmentOverrun` / `BadSegmentCount` | 00:53 |
| 恶意边界 14 项不 panic | `cargo run -- boundary …` | ✅ ALL PASS（exit=0） | 00:53 |
| 第三方 Python 实现一致 | `python check_docs.py` | ✅ 同结论；夹具与 protocol 示例语义一致 | 00:53 |
| 控制器镜像校验去重（task-9） | `grep -n "ImageVerifier\|ImageValidator" firmware/thermal-controller/src` | ✅ 已去重：`ImageVerifier` 已删除，`ota.rs:68,156,187,209,225` 全部改用 `thermal_core::ota::ImageValidator` | 2026-12-10 00:54 |
| 控制器 release 构建（无 radio） | `cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf` | ✅ exit=0（`Finished release … in 0.78s`，ELF 2,544,164 B @00:52:46） | 00:54 |
| 带 radio 构建（task-7） | `cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf --features radio` | ❌ **链接失败**：`rust-lld: undefined symbol: esp_rtos_semaphore_take / esp_rtos_queue_* / esp_rtos_current_task …`（59 warnings，含 `enum OtaError is never used` 等）。属 task-7（无线接线，仍 pending）范围 | 00:54 |
| 冻结修订哈希 | `Get-FileHash …` | ✅ `thermal-controller/src/ota.rs` 11,380 B @00:51:17（去重后由 20,057 B 缩小） | 00:54 |

**task-9 去重的代码级证据**（`firmware/thermal-controller/src/ota.rs`）：

```rust
:26  //! 用 `thermal_core::ota::ImageValidator`（流式）逐块校验，**本模块不再自带校验算法**
:68  ota::{ImageError, ImageInfo, ImageValidator},
:156 validator: ImageValidator,
:177 let capacity = capacity.min(OTA_IMAGE_MAX_BYTES);   // = min(0x1E0000, 1966080) = 1,966,080
:187 validator: ImageValidator::new(capacity),
:209 self.validator.update(chunk)?;                       // 先校验后落盘
:225 let info = self.validator.finish()?;                 // 权威结论（commit 内）
```

即：槽容量与协议上限取小后作为 `max_len`，校验算法单一来源在 `thermal-core`，
本验证者对 `thermal_core::ota` 的全部结论（§2.9）因此同样覆盖控制器上传路径；
`abort()`（:246）不切槽、`commit()`（:222）先 `finish()` 再 `activate_next_partition()`，
与 `protocol/README.md:87,101` 的"仅校验通过后切槽、失败不留可启动半写入槽"一致。

### 快照 D 追加复验（task-10/task-11 落地后）

| 复验项 | 命令 | 结果 | 时间 |
| --- | --- | --- | --- |
| 主机测试全绿（含新增 `tests/boot.rs` 9 例、ota 30 例、token `verify`） | `cargo test -p thermal-core` | ✅ **120 passed / 0 failed**，exit=0 | 2026-12-10 00:59 |
| 控制器 release 构建（无 radio） | `cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf` | ✅ exit=0 | 00:59 |
| 重新生成的仓库镜像（139,696 B）被接受 | `cargo run -- image/sweep/tamper firmware\thermal-controller.bin` | ✅ `Ok(length=139696)`，11 种块长 SAME，篡改/截断被拒 | 01:00 |
| 旧夹具镜像（139,728 B）仍被接受 | 同上 + `tests/data/esp_app_c3.bin` | ✅ `Ok(length=139728)` | 01:00 |
| 第三方 Python 实现与 thermal-core 一致（新旧两份镜像） | `python check_docs.py` | ✅ 两者结论逐字相同 | 01:00 |
| 恶意边界 14 项不 panic（快照 D 复跑） | `cargo run -- boundary …` | ✅ ALL PASS | 01:00 |

**仍未由本验证者复验的项**（验证期间对应任务仍在写入，见 §0 与 §4.1）：

- `--features radio` 构建：task-7（fw-radio）进行中，00:54 实测**链接失败**（`esp_rtos_*` 未定义符号）。
- 控制器 `on_boot` 改为复用 `thermal_core::boot::decide`：task-12（fw-hal）进行中。
  01:00 复查：`thermal-controller/src/ota.rs`（00:58:57，`29216F57C1F69585AA0F040990646197BBF831E421C3555E9AA604CF9211E6A2`）
  下 `cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf` **exit=0**（无需重编 ⇒ 当前源码可编译），
  但"回滚/确认行为与旧实现完全等价"这一功能性断言我只做了代码级比对，未做主机测试（该策略函数在
  `thermal_core::boot` 中，由 `tests/boot.rs` 9 个用例覆盖，见 §2.1.5）。
- 因此"全仓最终冻结修订"的构建结论需在 task-7 完成后补跑；
  如需要，通知本验证者即可（所有命令见 §6，复跑成本约 1 分钟）。

> ↓ 以上两项已在第二轮（§8）复验完成。

---

# 8. 最终冻结修订复验（第二轮，task-13）

验证时间 2026-12-10 01:02–01:08。冻结判据：`thermal-controller/src` 与 `thermal-core/src`
下全部 `.rs` 的最后修改时间为 **00:59:56**，本次验证全程（01:02–01:08）无新写入。

冻结修订 SHA-256（前 16 位）：

```text
thermal-core\src\ota.rs                013365B9E07F5B63…
thermal-core\src\boot.rs               977AC08AFA790DB5…
thermal-core\src\lib.rs                61B7C7F3F04E42EE…
thermal-controller\src\main.rs         A610733A5A18676C…
thermal-controller\src\ota.rs          29216F57C1F69585…
thermal-controller\src\radio\ble.rs    1989E18F1E1CAB66…
thermal-controller\src\radio\wifi.rs   22DB9D86CB16AEB3…
thermal-controller\src\radio\http.rs   6AC70AF694FD48FB…
thermal-controller\src\radio\mod.rs    7469E03F21C87AC9…
firmware\partitions.csv                8C225A4118E800BC…
```

## 8.1 主机测试（期望 120 passed / 0 failed）

```powershell
cargo test -p thermal-core        # exit=0
```

```text
9 (boot) + 18 (config) + 11 (control) + 7 (curve) + 9 (ntc) + 30 (ota)
 + 19 (protocol) + 11 (status) + 6 (store) + 0 (lib) + 0 (doc)
全部 test result: ok
```

✅ **120 passed / 0 failed**，`exit=0`，与预期一致。

## 8.2 两种构建：exit=0 且 0 warning（强制重编，非缓存）

先删掉本包产物以强制重编（`Removed 16 files, 29.4MiB total`），再分别构建，捕获全部输出：

```powershell
cargo clean -p thermal-controller --release --target riscv32imc-unknown-none-elf
cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf
cargo build -p thermal-controller --release --target riscv32imc-unknown-none-elf --features radio
```

```text
no-radio : Compiling thermal-controller v1.0.0 … → Finished `release` in 4.02s   exit=0   warning 行数 = 0
radio    : Compiling thermal-controller v1.0.0 … → Finished `release` in 18.43s  exit=0   warning 行数 = 0
```

ELF：

```text
no-radio  C:\Users\77077\thermal-fw-target\riscv32imc-unknown-none-elf\release\thermal-controller = 2,580,968 B
--features radio 同上路径 = 14,143,144 B   （与 lead 复核的数字一致 ✅）
```

✅ 两个构建都 exit=0、**0 warning**（此前 task-7 之前残留的 `undefined symbol: esp_rtos_*`
与 59 warnings 已消失）。

## 8.3 用**仓库自己的 partitions.csv**测镜像尺寸

```powershell
espflash save-image --chip esp32c3 --partition-table partitions.csv <elf> <out>.bin
```

```text
no-radio : Merge: false   App/part. size: 139,696/1,966,080 bytes,  7.11%   → tc-noradio-fresh.bin 139,696 B
radio    : Merge: false   App/part. size: 849,952/1,966,080 bytes, 43.23%   → tc-radio-fresh.bin   849,952 B
```

- 二者均 **≤ 1,966,080** ✅，分母就是仓库 `ota_0`/`ota_1` 的槽容量（若用 espflash 默认表会得到 0x3F0000，
  与仓库不符；本次显式传 `--partition-table partitions.csv`）。
- 镜像头：no-radio `segments=5, entry=0x42010072`；radio `segments=5, entry=0x42020072`。

**构建可复现性（顺带澄清 P-2 的性质）**：clean 前后两次独立构建得到的镜像
**SHA-256 完全相同**（no-radio `3DBE378BC32C4EE0FAECABC6BD4DDBD0A2A17632B28989F3E5C957E7693AA259`、
radio `A1D2A9DD4CC8C6520899411E97536F69DFFA7B7F9834C1F0E7C5614BF8033762`）⇒ 构建是确定性的，
**镜像哈希不同只可能来自源码不同**，不是时间戳之类的非确定性。

⚠️ 因此仓库里的 `firmware/thermal-controller.bin`（139,696 B，`8F592A9D…`）与当前冻结修订
构建出的 `3DBE378B…` **仍不一致**（同为 139,696 B，内容不同）⇒ 该 .bin 停留在更早的修订（见 N-2）。

## 8.4 真实镜像矩阵复跑（结论不变）

独立夹具 `C:\Users\77077\thermal-verify`（仓库外）：

```text
thermal-controller.bin  (仓库产物, 139,696) : whole=Ok(segments=5, entry=0x42010072, length=139696)  stream=Ok(同)
tc-noradio-fresh.bin    (当前源码, 139,696) : whole=Ok(segments=5, entry=0x42010072, length=139696)  stream=Ok(同)
tc-radio-fresh.bin      (radio,    849,952) : whole=Ok(segments=5, entry=0x42020072, length=849952)  stream=Ok(同)

radio 镜像 sweep: chunk=1/2/3/7/13/19/23/64/255/4096/65536 → 全部 SAME  (SWEEP SUMMARY: all chunk sizes agree with bulk)
radio 镜像 tamper: tamper[33]^=1→BadChecksum ; truncate(50%)→SegmentOverrun ; truncate(24B)→SegmentOverrun ;
                   append 64B padding→Ok(len=849952) ; segment_count=17→BadSegmentCount
radio 镜像 boundary: 14 项 PASS（含 real_image_accepted、real_image_tamper_and_truncate_rejected）→ BOUNDARY SUMMARY: ALL PASS
```

✅ 新镜像（139,696 B 版与 radio 849,952 B 版）上"接受 / 分片一致 / 篡改截断拒绝 / 边界不 panic"
四项结论与第一轮完全相同。第三方 Python 实现（`check_docs.py`）对 139,696 版同样给出
`Ok(segments=5, entry=0x42010072, length=139696)`。

## 8.5 无线实现审计（`src/radio/*` + `main.rs` 接线）

### 8.5.1 GATT 与 `protocol/README.md` 一致性 —— ✅ 无冲突

| 协议要求 | 实现（文件:行） | 结论 |
| --- | --- | --- |
| 服务 `a34f0000-…`，特征 `0001/0002/0003/0004`（:7-12） | `ble.rs:30-42`（常量清单）、`ble.rs:213-248`（宏内字面量逐字符相同） | ✅ |
| 四特征全部加密 + bonding（:7） | `ble.rs:220,230,239,247` = `permissions(encrypted)`；`ble.rs:404-409` Just Works + `set_secure_connections_only(true)`（拒绝 legacy pairing）；`ble.rs:49` `HostResources<…,1,1,1,4>`（4 个 bond） | ✅ （配对算法为 LE Secure Connections；实际 bonding 落盘需真机确认） |
| 不使用通知/无 CCCD（:11） | `ble.rs:214` 无 `notify`/`indicate` | ✅ |
| 上限 4096/256/1024/256（:9-12） | `ble.rs:160-163` `Channel::new(CONFIG/WIFI/STATUS/CONTROL_MAX_BYTES)` + `HeaplessString::<N>` | ✅ |
| STATUS 只收单字节 `0x03`（:11） | `ble.rs:106-109`（单字节 `0x03` → Snapshot）、`ble.rs:308-309`（Status 收到 JSON → Err）、`ble.rs:312-317`（Wifi/Control 不接受快照） | ✅ |
| 读快照 `0x04`/`0x05` + 1..19（:34） | `ble.rs:127-134`（`protocol::read_frame` → 加类型字节，`HeaplessVec<u8,20>`）；未先写 `0x03` 则回 `INVALID_HANDLE`（`ble.rs:341-346`） | ✅ |
| 写分帧 `0x01`/`0x02`、≤20、错误即清空（:33,35） | `ble.rs:104-117` 走 `thermal_core::protocol::WriteAssembler`；`ble.rs:362-368` 超 20 字节 → `reset()` + ATT 拒绝；`ble.rs:385` 任何错误 → `reset()` | ✅ |
| **末片成功响应前完成校验与应用**（:33） | `ble.rs:374-383`：`commit()`（校验/应用）在 `write.accept()` **之前** | ⚠️ 见 N-3（"应用+持久化"实际在 2 ms 内的主循环完成，不是响应前） |
| 断连清除未完成事务（:35） | `ble.rs:455`（新连接）、`ble.rs:468`（断连）`sessions.reset_all()` | ✅ |

### 8.5.2 HTTP OTA（`http.rs`）—— ✅ 与协议（含新增 409）一致

| 协议（`protocol/README.md:89-105`） | 实现 | 结论 |
| --- | --- | --- |
| `POST /api/v1/ota` 精确路径 | `http.rs:37,415-420`（`target != OTA_PATH` → 404） | ✅ |
| 200/400/401/404/405/409/413/500 全部存在 | `http.rs:42-56`（常量）+ 使用点 `:181-188,191-206,233-236,296-303`；409 在 `:186-189`（`in_flight` → `ota.error="ota_busy"`） | ✅ |
| 方法不是 POST → 405 | `http.rs:415-417`（注意：先判方法再判路径，两者都不对时回 405） | ✅（顺序差异，非冲突） |
| 令牌缺失/过期/已用/不符 → 401 | `http.rs:191-193`（缺失）、`:203-207`（`token.check()` 失败） | ✅ |
| 镜像最大 1,966,080 → 413 | `http.rs:197-199`；再对槽容量确认（`mod.rs:254-257`） | ✅ |
| 空镜像 → 400 | `http.rs:200-202`（`length == 0`）、`:247-251`（首个缓冲字节非 `0xE9`） | ✅ |
| **令牌"校验不核销、成功后才核销"**（:104-105） | `http.rs:74-87`（`check` = `UploadToken::verify`，`consume` 独立）、`:205`（只 check）、`:285-294`（**`finish()` 成功切槽之后**才 `consume`） | ✅ **P-4 已修**（见 N-4 的时序说明） |
| 无 3xx、无 TLS、响应体为空 | `http.rs:341-359` 只发 `HTTP/1.1 <code> … Content-Length: 0`；无 Location/301/302；`TcpSocket` 明文 | ✅ |
| 失败不留可启动半写入槽 | `http.rs:233-237,249,258,268,278,296-303,334-337` 全部走 `OtaUpdate::abort()`；`mod.rs:274-279` → `Session::abort()`（不切槽） | ✅ |
| 仅接受 STA 地址 | `main.rs:486,496,566` 用 `Sta::stack()`；`wifi.rs:98,119-121` `Interface::station()` | ✅（无 AP 接口，无其他监听地址） |
| 凭据不得出现在状态/日志/错误文本 | 见 §8.5.3 | ✅ |

补充观察（INFO）：

- 请求头超长（>1024 B）或首行无法按 CRLF 结束：`http.rs:369-376` 返回 `Err` → `handle` 返回 `Err`
  → `serve` 只 `socket.close()`，**不回任何状态码**。手机端只能按"连接中断"处理（协议的状态码表未覆盖此情形）。
- 令牌有效期在**请求开始时**判定（`http.rs:204`）。若上传跨越 5 分钟有效期，仍会成功；
  之后的 `consume` 失败被忽略（`http.rs:290-292` 有注释说明）。符合"只能成功使用一次"，无副作用。

### 8.5.3 凭据不外泄 —— ✅ 逐路径核对

- 凭据出入路径只有：BLE `Wifi` 特征 →（`thermal_core::protocol::parse_wifi_credentials` 校验）
  → `Mailbox.wifi_json`（`mod.rs:122-132`，注释明确"只转交，不打印"）→ 主循环 `drain_mailbox`
  → `storage.save_wifi` 写 flash（`main.rs:435-444`），日志只有固定串 `wifi: 凭据已保存/保存失败`。
- `WifiCredentials` 的 `Debug` 手写为 `ssid: <redacted>, password: <redacted>`（`wifi.rs:39-44`），
  杜绝 `{:?}` 泄漏。
- 状态对象字段固定（`status.rs` 的 `wifi:{connected,ipv4}`），不含 ssid/口令；
  全仓 grep `ssid|password|credentials` 的 30 处命中里**没有一处**把凭据写进日志、状态或错误文本。
- CONFIG 读回只走 `DeviceConfig`，其结构体无凭据字段。

### 8.5.4 `wifi.rs` 与 `esp_rtos::start` 位置

- ✅ **`stack()` 在 `run()` 之前取出**：`main.rs:496` `let stack = sta.stack();`（`wifi.rs:119-121`
  是 `&self`，文档也写明"请在进入 `Sta::run` 之前取出并复制"），随后 `main.rs:566` 把它交给
  `OtaServer::serve(stack, HTTP_PORT)`，`main.rs:570` 才是 `sta.run(&mut wifi_bridge)`。
- ⚠️ `esp_rtos::start` 的位置：**不是官方示例的顺序，但被 esp-rtos 0.4.0 显式支持**。
  - 本实现：`main.rs:150-155` 先 `executor.run(|spawner| spawner.spawn(radio_app(..)))`，
    `esp_rtos::start(timg0.timer0, FROM_CPU_INTR0)` 在 **任务内部**（`main.rs:206-210`，`App::new` 的第一条语句）。
  - 官方示例顺序（`esp-rtos-0.4.0/src/lib.rs:114-128`）是先 `esp_rtos::start(...)` 再跑执行器；
    `embassy/mod.rs:177-181` 也写"thread-mode executor … 需要先启动调度器"。
  - **但** `embassy/mod.rs:280-286` 明确写着："*The main task may start the scheduler from inside this
    executor, so we cannot require the scheduler to run already.*"，随后的守卫是
    `#[cfg(multi_core)]`。ESP32-C3 是单核 ⇒ 该 cfg 关闭。**二进制层面已证实**：radio ELF 中
    搜不到守卫字符串 `scheduler is not running on the current CPU`（`present = False`），
    而 `esp_rtos::start` 的断言串存在（`present = True`）。
  - 线程模式断言（`lib.rs:404-405`：必须 thread mode + ProCpu）在执行器 poll 内成立。
  - **上板风险（需实测，按风险从高到低）**：
    1. **栈共用**：`esp_rtos::start` 会把"当前上下文"变成 esp-rtos 主任务，并用
       `_stack_start_cpu0/_stack_end_cpu0`（`lib.rs:413-419`）取栈边界。此处当前上下文就是执行器线程，
       因此**主任务与 `radio_app` 共用同一栈**。深层异步调用链可能静默溢出（代码已把
       `HostResources`/`StackResources` 放堆上减轻，`main.rs:473-476`）。上板需观察是否出现
       栈溢出复位（`panic-halt` 表现为停机）。
    2. **隐式前置条件**：在 `esp_rtos::start` 之前不得出现任何依赖调度器的异步操作
       （`Timer`/`Instant::now()`/esp-radio 控制器）。当前 `radio_app` 的第一步就是 `App::new`
       且 `start` 是其中第一条语句，✅ 满足；但**这是脆弱的**——日后在它之前插入一个 `await`
       或 `RfController` 创建就会踩坑。建议在 `radio_app`/`App::new` 处加注释（现有注释已部分说明）。
    3. **依赖实现注释而非公开契约**：官方示例顺序是"先 start 后 run"。升级 esp-rtos 时该行为可能变化，
       建议上板前把这一条列入回归项。
    4. `#[ram(reclaimed)]` 无线堆（`main.rs:139-140`，`radio/mod.rs:63`）取自 bootloader 回收区，
       依赖 ESP-IDF 兼容 bootloader 且该 RAM 真被释放；换 bootloader 配置需重新验证。
- 其他（INFO）：`wifi.rs:147-151` 固定用 `Wpa2Personal(password)`，开放网络/WPA3 不在支持范围
  （协议未定义，属产品选择）。
- 其他（INFO）：无线路径**无 `unwrap()/expect()/panic!/unreachable!`**（对 `src/radio/**` grep 无命中）。

### 8.5.5 无线分支的调度与阻塞（`main.rs` join5）

- `main.rs:548-572` 用 `join5`（温控 `step` 循环 / `net_runner` / BLE / HTTP OTA / STA），
  温控分支用 `Timer::after_millis(IDLE_MS=2).await` 让出执行器；`step` 内**无 `await`**
  （`main.rs:354-357` 注释 + 通读确认），因此所有 `RefCell` 借用不跨挂起点。
- ⚠️ 但 `step() → drain_mailbox()` 里有**同步 flash 写**（保存配置/凭据，`main.rs:437,451`），
  会阻塞同一个执行器上的 BLE/HTTP/Wi-Fi 数十毫秒。`protocol/README.md` 只要求"无线不得阻塞本地温控"，
  本地温控与它们在**同一任务**里，顺序执行 ⇒ 不违反协议；上板需确认这不触发 HTTP 上传超时
  （socket 超时 30 s，`http.rs:61`）。

## 8.6 `on_boot` 复用 `thermal_core::boot::decide` —— ✅ 等价

- `thermal-controller/src/ota.rs:146`：`match boot::decide(map_state(state), self_check_ok)`。
- `Confirm` → `set_current_ota_state(Valid)` → `BootOutcome::Confirmed`（:148-151）；
  `Rollback` → `set_current_ota_state(Invalid)` + `activate_next_partition()` → `RolledBack`（:153-159）；
  `None` → `NotPending`（:161）；构造/读取失败 → `Unknown`（:137,143,150,157）。
- `map_state`（:169-179）覆盖 `New/PendingVerify/Valid/Invalid/Aborted`，并用 `_ => Undefined` 兜底
  `#[non_exhaustive]` 的未来取值；策略层对 `Undefined` 返回 `None`（`boot.rs:55-58`）⇒ 不动 otadata，安全。
- 与旧实现的等价性：旧代码是"非 New/PendingVerify 直接返回 NotPending"，新代码由 `decide` 对同样 4 个
  状态返回 `None` ⇒ **逐状态等价**；`thermal-core/tests/boot.rs` 用
  `decide_covers_all_six_states_times_two`（6 状态 × 2 自检）、`pending_states_are_the_only_ones_acted_on`、
  `confirmed_or_already_rolled_back_images_are_left_alone` 三个用例把该策略钉住（§8.1 全绿）。
- 文档化限制保留：`:126-132` 说明 bootloader 侧自动回滚需要 `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`，
  espflash 预编译 bootloader 默认未开 ⇒ "自检失败 → 主动标记 Invalid + 切槽"是本固件的回滚职责；
  **上板必须验证**（见 §8.10）。

## 8.7 复核 P-1：`Vs` 是否存在运行时测量路径 —— 结论：**lead 的论断成立**

硅与工具链证据（ESP-IDF 6.0.2 源码 + esp-hal 1.2.3）：

```text
components/soc/esp32c3/include/soc/adc_channel.h
  ADC1_GPIO0_CHANNEL 0 … ADC1_GPIO4_CHANNEL 4     ← ADC1 只有 GPIO0..GPIO4
  ADC2_GPIO5_CHANNEL 0                            ← ADC2 只有 GPIO5
components/soc/esp32c3/include/soc/soc_caps.h
  :99  SOC_ADC_CHANNEL_NUM(PERIPH_NUM)  ((PERIPH_NUM==0)? 5 : 1)
  :100 SOC_ADC_MAX_CHANNEL_NUM          (5)
ESP-IDF 6.0.2 全 components 目录 grep "ADC_CHANNEL_VDD" → 无任何命中（C3 没有内部 VDD 通道）
```

本板占用（`Rev I 固件交接.md:26-40` + 实现）：GPIO0/GPIO1 = 测速、GPIO3 = NTC（就是被测信号本身）、
GPIO4 = fan_a PWM、GPIO5 = PUMP_EN。**GPIO2 未被交接文档分配、固件中也没有任何引用**，
但它同样没有连到 3.3 V 轨（交接文档 GPIO 表与接线表都没有该网络）。
另外 ADC2（GPIO5）在 ESP32-C3 上与射频共用，本项目又启用了 Wi-Fi，进一步不可用。

⇒ **没有运行时测 Vs 的通路**；"实测"只能是台面标定后写进配置 `ntcSupplyMv`。lead 的定论正确，
`INTERFACES.md:17-21` 的说明与 `hw/ntc.rs` 注释方向正确。

⚠️ 但 `INTERFACES.md:18` 的理由有一处**事实错误**（见 N-1）：它写「GPIO0/1/2 已作测速输入」，
而实际只有 GPIO0/GPIO1 是测速（fan_b 测速在 GPIO10），GPIO2 是**未分配**引脚。
结论不变，但理由应改成"PCB 未把 3.3 V 轨引到任何 ADC 引脚（GPIO2 未分配且未接该网络）"。

## 8.8 仓库一致性（README / firmware/README / INTERFACES / protocol）

已更新且与实现一致 ✅：

| 文档 | 与实现/实测的对应 | 结论 |
| --- | --- | --- |
| `README.md:22,31` | radio 构建命令；"实测产物：默认 139,696 B，`--features radio` 849,952 B（槽上限 1,966,080）" | ✅ 与 §8.3 实测**逐位一致** |
| `protocol/README.md:98` | 409 行 | ✅ 与 `http.rs:54,186-189` 一致 |
| `protocol/README.md:104-105` | "令牌只在镜像成功写入 inactive 槽并切换启动分区后才核销；失败不消耗；同一时刻只允许一个会话" | ✅ 与 `http.rs:74-87,205,285-294` 一致 |
| `firmware/README.md:62,64` | 两种构建的 ELF/镜像尺寸与占用率表 | ✅ 与实测一致 |
| `firmware/README.md:108,114` | OTA 流式校验用 `thermal_core::ota::ImageValidator`；回滚策略 `thermal_core::boot::decide` | ✅ |
| `firmware/README.md:27-28` | target 目录 `../../../thermal-fw-target` = `C:\Users\77077\thermal-fw-target` | ✅ 与 `cargo metadata` 一致 |
| `INTERFACES.md:17-21,243-244,349` | Vs 说明、`ImageValidator` 签名、`hw/ntc.rs` 描述 | ✅（除 N-1 的 GPIO2 措辞） |
| `firmware/README.md` Flash 布局表 | 分区表 | ✅ 第一轮已用 espflash 比对 |

新发现（见问题清单）：**N-1**（INTERFACES GPIO2 措辞）、**N-2**（仓库 .bin 非冻结修订产物）、
**N-3**（BLE 写响应早于落盘）、**N-4**（令牌核销时序的 INFO 说明）、
**N-5**（`mobile/AUDIT.md` 状态码表缺 409，且列了协议没有的 403）。

## 8.9 问题清单更新

| 编号 | 首轮结论 | 本轮状态 |
| --- | --- | --- |
| **P-1** Vs 无实测路径 | 中 | **已定论（关闭为文档问题）**：运行时确无测量通路（§8.7，硅证据），"实测"= 台面标定写入 `ntcSupplyMv`，已写进 `INTERFACES.md:17-21` 与 `hw/ntc.rs`。残留 N-1（措辞） |
| **P-2** 仓库 .bin 与源码不符 | 低 | **仍存在（更新）**：本轮证明构建是确定性的，故哈希差异 = 修订不同；当前 .bin `8F592A9D…`(139,696) ≠ 冻结修订构建 `3DBE378B…`(139,696) → 见 N-2 |
| **P-3** `esp_app_desc.idf_ver="0.0.0"` | 观察 | 仍存在（无影响，OTA 路径不读该字段） |
| **P-4** 失败上传烧令牌 | 低 | **已修 ✅**：`TokenGate::check`（只读 `UploadToken::verify`）在请求开始，`consume` 只在 `finish()` 成功切槽后（`http.rs:74-87,205,285-294`）；协议 `:104-105` 同步更新 |
| **P-5** 旧夹具/旧实现自洽但错 | 过程 | 已修（真实镜像夹具 + 30 个 ota 用例，§8.1） |
| **P-6** 并发编辑导致瞬时编译失败 | 信息 | 本轮冻结修订上无此现象（§8.2 两次强制重编均 0 warning） |

**本轮新增**：

- **N-1【低｜文档】** `firmware/INTERFACES.md:18` 写「GPIO0/1/2 已作测速输入」，实际 GPIO2 **未分配**
  （测速为 GPIO0/GPIO1/GPIO10，见 `Rev I 固件交接.md:28-35` 与 `main.rs:298`）。
  影响：仅为推理依据的准确性；结论（无 Vs 测量通路）不变。
  复现：`grep -n "GPIO2" "Rev I 固件交接.md" firmware/INTERFACES.md firmware/thermal-controller/src -r`。
  建议：改为"GPIO2 未分配且未接 3.3 V 轨，PCB 未把电源轨引到任何 ADC 引脚（ADC2/GPIO5 与 Wi-Fi 共用）"。
- **N-2【低｜产物】** `firmware/thermal-controller.bin`（`8F592A9D…`，139,696 B，00:59:12）
  不是冻结修订的构建结果（冻结修订重建为 `3DBE378B…`，同为 139,696 B）。
  影响：拿它做 OTA 冒烟等同于测"上一个修订"。建议收尾时重新生成，或在 `firmware/README.md`
  标注该文件为构建产物、以源码为准（与 P-2 同一建议）。
- **N-3【低｜协议语义】** `protocol/README.md:33` 说"末片成功响应表示 JSON 已校验并**应用/持久化**"，
  而实现是：BLE 侧**同步完成校验**并把动作投进 `Mailbox`（`radio/mod.rs:115-120`），
  真正"应用 + 写 flash"在温控主循环的下一次迭代完成（`main.rs:357-359,416-445`，间隔 ≤ 2 ms，
  flash 写本身再耗时数十 ms）。
  影响：手机在收到写响应后**立刻**回读配置/状态，理论上可能读到旧值（窗口 ≥ 2 ms + flash 写时长）；
  另外 `Mailbox.config` 是**单槽**（`radio/mod.rs:72`），同一窗口内的两次配置写会后者覆盖前者，
  而两者都已收到成功响应。
  复现/上板验证：BLE 写 CONFIG 后立即写 `0x03` 读快照，比对是否已是新值；连续两次写观察是否丢一次。
  建议：要么在文档中把措辞改为"已校验并入队，随后由本地循环应用/持久化"，
  要么把 `apply_config` 改成同步应用（`Shared` 可直接改，只有 PWM 需要主循环）。
- **N-4【信息｜时序】** 令牌有效期在**请求开始**判定，上传跨越 5 分钟仍会成功返回 200 且
  `consume` 失败被忽略（`http.rs:204,290-294` 有注释）。语义上仍是"最多成功一次"，无安全影响；
  建议在协议里补一句"令牌在请求受理时判定有效性"。
- **N-5【低｜文档/手机端】** `protocol/README.md:98` 已定义 **409**（已有 OTA 会话进行中），
  但 `mobile/AUDIT.md:217-227` 的状态码表**没有 409**，反而列了协议中不存在的 **403**
  （标注"协议未列（保留兼容）"）；`mobile/web/app.js` 也没有 409 分支（会落到兜底文案）。
  影响：多设备/并发上传时手机提示为通用"设备拒绝固件上传（HTTP 409）"，可接受但不精确。
  复现：`grep -n "409\|403" mobile/AUDIT.md protocol/README.md`。建议由手机端 owner 补一行 409
  （并说明 403 不在协议内）。

## 8.10 未验证项（仍需真机/真环境）

1. **烧录与启动**：两种镜像实际烧到 C3、启动日志（`safe: PUMP_EN=0 FAN_EN=0`）、
   `#[ram(reclaimed)]` 无线堆是否可用、`radio_app` 是否稳定运行（§8.5.4 风险 1、2、4）。
2. **BLE**：LE Secure Connections 配对与 bonding 落盘、20 字节分帧端到端、`0x03` 快照、
   非加密连接必须失败、凭据不回显（本轮只做了代码级核对）。
3. **HTTP OTA 端到端**：真实上传 849,952 B（radio）/139,696 B 镜像、401/400/409/413/500 的实际返回、
   切槽重启、以及"自检失败 → 标记 Invalid + 切槽回滚"演练（§8.6 的限制：预编译 bootloader 不自动回滚）。
4. **N-3 的时序**：写 CONFIG 后立即回读是否已是新值；同一窗口连写两次是否丢配置。
5. **并发/阻塞**：`drain_mailbox` 的同步 flash 写期间 BLE/HTTP 是否超时（§8.5.5）。
6. 其余真机项与上板清单沿用 §4、§5（PWM 反相波形、NTC 实物、测速、超温报警、两线/四线负载、
   断网后本地温控继续运行、UART `DOWNLOAD` 后 ROM 握手）。

## 8.11 本轮结论

- 主机测试 **120/120 全绿**；两种构建 **exit=0 且 0 warning**；两种镜像在**仓库自己**的分区表下
  **139,696 B / 849,952 B，均 ≤ 1,966,080**，且构建可复现。
- 真实镜像矩阵（含 radio 镜像）在第一轮的全部结论上**保持不变**：接受、分片一致、篡改/截断被拒、边界不 panic。
- 无线实现与 `protocol/README.md`（含新增 409 与令牌语义）**逐条一致**；凭据无外泄路径；
  `stack()` 在 `run()` 之前取出；`esp_rtos::start` 的位置虽非官方示例顺序，但
  **被 esp-rtos 0.4.0 显式支持（单核、守卫已编译掉，二进制已验证）**，剩余为上板风险清单。
- `on_boot` 已确实复用 `thermal_core::boot::decide`，逐状态等价，`#[non_exhaustive]` 有安全兜底。
- P-1 经硅级证据复核**成立**（无运行时 Vs 测量通路），仅其文档措辞有 1 处需更正（N-1）；
  P-4（令牌先核销）**已修**；P-2 更新为 N-2；新增 3 条 LOW 与 1 条 INFO（N-3/N-4/N-5 及 N-1）。

---

## 9. 运行统计、曲线方案与临时风扇控制验收

**状态：待验收。** 以下是新增功能的发布门槛；前述旧修订的主机、构建及协议结论不是本轮验收证据。上板记录需注明固件修订、App 构建号、Rev I 板号、各接口负载及接线方式，并附波形、RPM 对照、BLE 回读或日志。未测项保持待验收。

### 9.1 主机与固件集成检查

- [ ] 统计：覆盖 0 °C、5 °C 分桶边界、90 °C、稀疏桶、空数组及三路独立取样；测试无测速为 `rpmSamples: 0`、`averageRpm: null`，且 RPM 平均值只使用有效测速样本。
- [ ] 采样与存储：每 5 秒一个常规样本；温度无效、故障保护、自检、手动满速及 OTA 均跳过。长跑与接近计数上限用例验证计数不回绕、均值有效、聚合固定 RAM 不超过 1 KiB，并确认单独采样、读取与清空统计均不产生 Flash 写入。
- [ ] BLE：在默认 ATT MTU 下，校验加密要求、三种 `[0x03, 编号]` 选择、非法长度/编号拒绝、`0x04` / `0x05` 拼接与 3072 字节上限；读取某路不依赖先读其他路，常规 STATUS 不附带统计。验证旧固件无统计特征时原 GATT 操作仍可用。
- [ ] CONFIG：验证 `curves.replace` 的组成员匹配、未知/重复组、未知字段、非法数值及曲线边界。任何一组不合法时整笔拒绝；成功时未指定组和所有非曲线字段不变，并从设备回读确认。模拟持久化或回读失败，确认不会显示成功。
- [ ] 暂控：验证接口选择、非法字段、固件倒计时、停止、超时、断线，及配置写入和 OTA 与暂控互斥。覆盖保护抢占、三线/四线 FG、无脉冲、不完整窗口和前 3 秒起转段，核对退出后仍按原曲线运行，水泵不被暂控强制满速。

### 9.2 Android 联调检查

- [ ] 支持新功能的固件与 Android 原生壳配对后，查看实时温度/输出百分比/RPM，按 A/B/水泵切换温区统计，核对样本数、空桶和无测速提示。
- [ ] 实测复制 JSON、保存文件、粘贴和选取文件；导出无热点密码、OTA 令牌和设备唯一标识，不自动发往 AI。核对预览、非法字段拒绝、一次确认只写一笔 CONFIG、读回失败提示，以及本地方案同设备切换、8 套上限和成员变化拒绝。
- [ ] 核对自检结果、无有效测速提示、满速倒计时和「恢复自动」；旧固件接入仍可连接和调速并提示升级，共享页面在没有新桥接的壳中隐藏新增操作。应用验收步骤见 [手机端说明](../mobile/README.md#android-验收清单)。

### 9.3 Rev I 实板发布门槛

- [ ] **从已有配置升级。** 烧录前后留存完整 CONFIG 回读，逐项比对 PWM 频率、接线模式、PPR、分组、曲线、探头校准和保护阈值。常规运行期间断开手机，重新连接应仍有统计；断电重启后只清空统计，已保存配置仍一致。改变温控参数后，旧代次统计不再与新曲线混用。
- [ ] **四线风扇。** 用已知 PPR 和独立测速参考分别验证 J3/J6；确认自检不受组内 `tachOutput` 限制，10 秒内排除前 3 秒及跨起止边界的不完整窗口，显示的最高 RPM 与完整有效窗口一致。独立满速能维持其他接口原状态，核对最长 30 秒、手动停止和断线后恢复自动，不强制水泵满速。
- [ ] **三线风扇与共享供电（EN 斩波）。** 在 `three_wire` 下实测共用的 `FAN_EN`（GPIO6）斩波波形与两路独立 FG：确认频率/占空比符合配置、两只风扇按同一档位运行（占空比取两者最大值）、满速时为 100% 恒高。对 J3/J6 分别运行自检，记录另一口是否同时上电；核对另一口（不占用 EN 的那只风扇）通道恒释放。测试 `two_wire` / `three_wire` 负载与独立 PWM 风扇混接：4 线风扇上电时 `FAN_EN` 必须保持 100%（不得斩波），且若无法保持无独立速度控制的另一路状态，必须拒绝该单口满速。
- [ ] **无测速负载与保护抢占。** 分别用无 FG 负载或断开测速线核对状态、统计与自检的无测速语义。模拟探头故障、超温以及 OTA/配置写入竞争，核对固件保护优先和暂控退出，OTA、配置写入各自与暂控互斥，故障保护与 OTA 期间不混入常规统计。
- [ ] **EN 驱动级能否按斩波频率工作。** 2/3 线调速的发布闸门是 EN 斩波实测：用示波器确认 J3.2/J6.2、J2.2 的波形频率与占空比符合配置，并确认 EN 级不是"带软启动的负载开关/后级大电容"以致高频被平滑。若只能低频工作，必须把 `frequencyHz` 限制在实测可用区间（建议 100–1000 Hz）后再发布，不得沿用 25 kHz 默认值当作已通过。
