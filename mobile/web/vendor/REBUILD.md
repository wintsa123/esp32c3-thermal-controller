# 离线 Three.js 构建

在 `mobile/web/index.html` 中，用经典脚本加载产物，顺序放在场景脚本之前：

```html
<script src="./vendor/thermo-three.min.js" defer></script>
<script src="./pcb-scene.js" defer></script>
```

脚本在 `window.ThermoThree` 暴露构建脚本 `publicNames` 中的 API。
运行时不需要 npm、CDN 或其他 Three.js 文件。`WebGLRenderer` 需要 WebGL 2，
无可用 WebGL 2 上下文时由页面维持 2D fallback。构建的**语法**目标是
ES2018、Chrome 69 和 Safari 15；它不提供浏览器 API 或 GPU 功能的 polyfill。
采用 Three.js `0.186.0`（r186），避免 r187 在 WebGL 渲染器中新增的
`WeakRef` / `FinalizationRegistry` 运行时依赖。

## 重建与校验

需要 Node.js 18+ 和 npm。仅安装阶段需要联网，依赖与缓存均放在临时目录，
不修改项目依赖或全局包。从仓库根目录执行（PowerShell）：

```powershell
$tools = Join-Path ([IO.Path]::GetTempPath()) ('thermo-three-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tools | Out-Null
npm install --prefix $tools --cache (Join-Path $tools 'npm-cache') --save-exact `
  --registry https://registry.npmjs.org --no-audit --no-fund three@0.186.0 esbuild@0.28.2
if ($LASTEXITCODE -ne 0) { throw '临时依赖安装失败' }
node scripts/bundle-thermo-three.mjs $tools
```

如需只做验证且不写入仓库文件：

```powershell
node scripts/bundle-thermo-three.mjs $tools --check
```

脚本核对依赖版本，按具名导出做 tree-shaking，生成唯一的压缩 IIFE，
并检查产物没有未打包的导入、能作为经典脚本执行且导出完整。`--check`
从同一组输入重建并比较 bundle 和许可证（允许 Git 转换行尾）；
运行时可分发的 MIT 许可证 `three.LICENSE.txt` 取自 Three.js npm 原包。
