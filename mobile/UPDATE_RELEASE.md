# Android 在线更新发布

## 首次启用

**当前已接上 GitHub 分发**（见下节），更新源、公钥与首个签名清单都在仓库里，无需再手工准备。未配置时 APK 和内置 HTML 正常离线运行，更新中心显示「此版本尚未配置在线更新源」。

## 当前配置：GitHub 分发

- **清单地址**：`https://raw.githubusercontent.com/wintsa123/esp32c3-thermal-controller/main/update/manifest.json`
- **发布目录**：仓库根 `update/`（`manifest.json` + 各更新包，同一目录、无子目录）。
- **更新签名私钥**：`C:\Users\77077\update-keys\update-key.pem`（**仓库外，切勿提交**；公钥已写入 `mobile/android/gradle.properties` 的 `updatePublicKey`）。
- 当前发布条目：`app-1.1.10.apk`（APK）、`web-1.1.10.zip`（HTML）、`firmware-1.1.8.bin`（固件），`sequence = 1`，有效期一年。

**发布新版的完整流程**（GitHub 作为唯一分发源）：

1. 把新包放进 `update/`，文件名必须 ASCII 且**不与历史包同名**；同时在 `update/release.json` 里更新对应条目。
2. 把 `release.json` 的 `sequence` **严格加一**，并按需延长 `expiresAt`（过期后 App 会拒绝整份清单）。
3. 删除旧的 `update/manifest.json`（脚本用 `wx` 写入，不会覆盖），然后运行：

   ```powershell
   node scripts/build-mobile-update.cjs update\release.json C:\Users\77077\update-keys\update-key.pem
   ```

4. `git add update/ && git commit && git push`：推送后 GitHub 即对外提供新清单。

注意事项：

- `raw.githubusercontent.com` 有约 5 分钟缓存，推送后不会立刻生效；它**必须保持可直接返回 200**（App 不跟随重定向），所以只能用 `raw.githubusercontent.com/<user>/<repo>/<branch>/<path>` 这种直链，不能用 `github.com/.../raw/...`（会 301）。仓库若改为私有，此源立即失效，需改用下面的 Cloudflare 方案并重新出包。
- APK 内置了该地址与公钥，**换分发源必须重新构建 APK**（`-PupdateManifestUrl=...`）。

## 备选：Cloudflare Pages 分发（国内更稳）

1. 在 Cloudflare Pages 新建项目，把 `update/` 目录内容作为静态站点上传（或用 `npx wrangler pages deploy update --project-name <name>`）。得到 `https://<name>.pages.dev/manifest.json`。
2. 用新地址重新构建客户端：

   ```powershell
   gradle -p mobile/android :app:assembleRelease `
     -PupdateManifestUrl=https://<name>.pages.dev/manifest.json `
     -PupdatePublicKey=<updatePublicKey>
   ```

3. 之后每次发布会：重签清单 → 上传到 Pages。`sequence` 仍须严格递增；建议在 Cloudflare 上对 `manifest.json` 设 `Cache-Control: max-age=60` 之类的短缓存。

GitHub 与 Cloudflare 可以并存（同一份 `update/` 目录两处部署），但**APP 里烧死的是哪一个源，就必须保证那一个可用**。

1. 准备可由手机访问的静态 HTTPS 目录，清单文件固定命名为 `manifest.json`。清单和每个更新包必须同目录、匿名可读、直接返回 HTTP 200，无跳转。
2. 在受控发布环境准备一对 ECDSA P-256 更新签名密钥。**私钥只用于离线签署清单**，不要存入项目、APK、网页或静态目录；Gradle 只接收公钥。
3. 用下方签名脚本输出的 `updatePublicKey` 与 HTTPS 清单地址构建客户端。示例（把占位值替换为实际值）：

   ```powershell
   gradle -p mobile/android :app:assembleRelease `
     -PupdateManifestUrl=https://updates.example.com/rev-i/manifest.json `
     -PupdatePublicKey=<SPKI-Base64> -PwebRevision=7
   ```

   仍须使用与设备上已安装正式版相同的 APK 签名证书签署发布 APK。**APK 签名和更新清单签名是两套独立机制**。首次接入更新源需要先安装含该源和公钥的 APK。

## 发布文件

- **APK**：正式签名的完整 APK；`revision` 等于 `versionCode`，`version` 等于 `versionName`。按 Android 版本号递增，应用内安装由系统确认。APK 自动随包携带 `mobile/web`。
- **HTML**：把 `mobile/web` 里面的资源直接打到 ZIP 根目录，**不要包含外层 `web/`**。至少包含 `index.html`、`app.js`、`thermal-tools.js`、`styles.css`、`curve-editor.js`、`curve-editor.css`、`pcb-scene.js`、`icon.svg`、`pcb-fallback.svg`、`vendor/thermo-three.min.js`；同时保留随附的第三方许可。Web 修订号在所有 APK 和 HTML 发布之间单调递增，APK 中的 `webRevision` 对应该 APK 内置页面修订。页面所需原生接口变化时同步提高 `minApk`。发布运行统计和曲线方案页面时，`minApk` 至少为首个支持 `AndroidBridge.thermalApiVersion()` 的 APK 版本码。
- **固件**：只上传 Rev I ESP32-C3 的 **radio OTA 应用 `.bin`**；不能传整片 `radio-merged.bin`、bootloader 或分区表。`revision` 固定为 `0`，`version` 必须与固件 BLE 状态回报一致，`minFirmware` 为兼容 OTA 的最低已装版本。两者都使用 `x.y.z` 数字版本。

下载限额分别为 APK 64 MiB、HTML ZIP 16 MiB（解包后 32 MiB）、固件 1,966,080 字节。每次使用新的包文件名，不覆盖分发过的包。

## 生成并发布清单

把待发布的包和 `release.json` 放在新的本地发布目录。可以只保留需要发布的包条目；希望用户同时仍能获取其他更新时，应保留对应条目和原包。示例版本与有效期仅作模板：

```json
{
  "sequence": 8,
  "expiresAt": "2027-01-31T00:00:00Z",
  "apk": {"version":"1.1.7","revision":8,"minApk":7,"path":"thermo-1.1.7.apk"},
  "html": {"version":"1.1.7","revision":8,"minApk":7,"path":"html-r8.zip"},
  "firmware": {"version":"1.1.6","revision":0,"minApk":7,"minFirmware":"1.1.5","path":"rev-i-radio-1.1.6.bin"}
}
```

```powershell
node scripts/build-mobile-update.cjs <发布目录>/release.json <外部密钥目录>/update-key.pem
```

脚本只在离线目录生成 `manifest.json`，不上传、不覆盖已有清单；如使用加密 PEM，从受控环境提供 `UPDATE_KEY_PASSPHRASE`。脚本对包计算 `size` 与 `sha256`；`manifest.json` 的 `payload` 是原始 UTF-8 JSON 字节的标准 Base64，`signature` 是对这些字节用 SHA-256 / ECDSA 签署所得 ASN.1 DER 的标准 Base64。签名后的 payload 包含 `schemaVersion: 1` 和 `product: thermocontrol-rev-i`，请勿手工编辑输出。

先上传包，再上传 `manifest.json`。每次修改清单内容或续期，`sequence` 必须严格增加；建议让清单不被 CDN 长时间缓存。检查手机时间是否正确。App 不跟随重定向，更新包文件名只允许 ASCII 字母、数字、`._-`。

## 现场验证

- 初次安装配置了更新源的 APK，断网启动时仍能使用本地页面和蓝牙。
- 发布独立 HTML：启动自动检查、下载完成询问是否刷新；选择「下次打开」后，重新打开 App 应自动换页。页面启动失败会回退，不影响固件。
- APK 安装要在 Android 系统界面确认；首次可能需先授权温控器应用安装未知应用。
- 固件先通过手机外网下载，再接主板热点上传。运行版本检查和授权均通过 BLE；设备热点不提供外网。用测试设备核对写入、重启和 BLE 回报版本。
