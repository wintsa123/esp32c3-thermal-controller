import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createContext, Script } from 'node:vm';

const threeVersion = '0.186.0';
const esbuildVersion = '0.28.2';
const bundleName = 'thermo-three.min.js';
const licenseName = 'three.LICENSE.txt';
const publicNames = [
  'WebGLRenderer', 'Scene', 'OrthographicCamera', 'Object3D', 'Group', 'Mesh',
  'InstancedMesh',
  'BoxGeometry', 'CylinderGeometry', 'PlaneGeometry', 'RingGeometry',
  'TorusGeometry', 'SphereGeometry', 'MeshStandardMaterial', 'MeshBasicMaterial',
  'LineBasicMaterial', 'BufferGeometry', 'Float32BufferAttribute', 'Line',
  'LineSegments', 'EdgesGeometry', 'HemisphereLight', 'DirectionalLight',
  'AmbientLight', 'Vector2', 'Vector3', 'Color', 'MathUtils', 'Raycaster',
  'DoubleSide', 'SRGBColorSpace', 'CanvasTexture', 'Path', 'Shape', 'ExtrudeGeometry',
  'CircleGeometry',
];

async function main() {
  const [toolchainPath, mode, ...extra] = process.argv.slice(2);
  if (!toolchainPath || (mode !== undefined && mode !== '--check') || extra.length) {
    throw new Error('用法：node scripts/bundle-thermo-three.mjs <临时工具目录> [--check]');
  }

  const toolchain = resolve(toolchainPath);
  const vendor = fileURLToPath(new URL('../mobile/web/vendor/', import.meta.url));
  const threeRoot = join(toolchain, 'node_modules', 'three');
  const threePackage = JSON.parse(await readFile(join(threeRoot, 'package.json'), 'utf8'));
  const esbuild = createRequire(import.meta.url)(join(toolchain, 'node_modules', 'esbuild'));
  assert.equal(threePackage.version, threeVersion, 'Three.js 版本不匹配');
  assert.equal(esbuild.version, esbuildVersion, 'esbuild 版本不匹配');

  const result = await esbuild.build({
    absWorkingDir: toolchain,
    stdin: {
      contents: `export { ${publicNames.join(', ')} } from 'three';`,
      resolveDir: toolchain,
      sourcefile: 'thermo-three-entry.js',
    },
    outfile: bundleName,
    bundle: true,
    format: 'iife',
    globalName: 'ThermoThree',
    platform: 'browser',
    target: ['es2018', 'chrome69', 'safari15'],
    treeShaking: true,
    minify: true,
    legalComments: 'eof',
    banner: { js: `/*! Three.js ${threeVersion} (MIT); see ${licenseName}. */` },
    logLevel: 'warning',
    metafile: true,
    write: false,
  });

  // 确保只有一个产物，且没有拆包、外部模块或资源导入。
  const outputs = Object.values(result.metafile.outputs);
  assert.equal(result.outputFiles.length, 1);
  assert.equal(outputs.length, 1);
  assert.deepEqual(outputs[0].imports, [], '产物含未打包的导入');
  assert.equal(result.warnings.length, 0, '构建出现警告');
  const bundle = result.outputFiles[0].text;
  const license = await readFile(join(threeRoot, 'LICENSE'), 'utf8');

  // 用经典脚本语义加载；顶层 var 应直接成为 window 的属性。
  const sandbox = createContext({});
  sandbox.window = sandbox;
  new Script(bundle, { filename: bundleName }).runInContext(sandbox, { timeout: 1000 });
  assert.deepEqual(Object.keys(sandbox.window.ThermoThree).sort(), [...publicNames].sort());
  for (const name of publicNames) {
    assert.notEqual(sandbox.window.ThermoThree[name], undefined, `缺少有效导出：${name}`);
  }

  const files = [[bundleName, bundle], [licenseName, license]];
  if (mode === '--check') {
    for (const [name, content] of files) {
      const checkedIn = await readFile(join(vendor, name), 'utf8');
      // 允许 Git 在 Windows 工作区将 LF 转为 CRLF。
      assert.ok(checkedIn.replace(/\r\n/g, '\n') === content.replace(/\r\n/g, '\n'),
        `${name} 与重建结果不一致`);
    }
  } else {
    await mkdir(vendor, { recursive: true });
    for (const [name, content] of files) {
      await writeFile(join(vendor, name), content, 'utf8');
    }
  }

  const hash = createHash('sha256').update(bundle).digest('hex');
  console.log(`${bundleName}: ${Buffer.byteLength(bundle)} bytes, SHA-256 ${hash}`);
  console.log(`Three.js ${threeVersion} / esbuild ${esbuildVersion}：${publicNames.length} 项导出，${mode === '--check' ? '重建结果一致' : '构建完成'}`);
}

main().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
