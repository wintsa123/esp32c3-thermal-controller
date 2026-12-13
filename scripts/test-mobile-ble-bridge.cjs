'use strict';

const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const { test } = require('node:test');
const { runInNewContext } = require('node:vm');

const app = readFileSync(join(__dirname, '../mobile/web/app.js'), 'utf8');
const html = readFileSync(join(__dirname, '../mobile/web/index.html'), 'utf8');
const mainActivity = readFileSync(join(__dirname, '../mobile/android/app/src/main/java/com/thermocontrol/mobile/MainActivity.kt'), 'utf8');
const device = { id: 'thermo-test', name: '测试温控器' };
const bridgeTimeout = '设备响应超时，请检查连接后重试。';
const noop = () => {};

test('renderer failure rejects only an unaccepted HTML trial', () => {
  assert.match(mainActivity, /val wasTrial = webTrial != null\s+val failed = webTrial \?: webPage\.artifact\s+if \(wasTrial && failed != null\) onlineUpdates\.rejectTrial\(failed\)/);
  assert.match(mainActivity, /openLocalPage\(if \(wasTrial\) onlineUpdates\.activeWeb\(\) else null\)/);
});

// 模拟桥接和页面切换所用的 DOM 行为。
function element(tag) {
  const handlers = new Map();
  return {
    tag, children: [], dataset: {}, hidden: false, attributes: {},
    open: false, style: {}, offsetWidth: 360, offsetHeight: 600, rect: null,
    classList: { add: noop, remove: noop, toggle: noop },
    getBoundingClientRect() { return this.rect || { width: 360, height: 600, top: 100, left: 20 }; },
    append(...children) { this.children.push(...children); },
    replaceChildren(...children) { this.children = children; },
    setAttribute(name, value) { this.attributes[name] = String(value); },
    getAttribute(name) { return Object.prototype.hasOwnProperty.call(this.attributes, name) ? this.attributes[name] : null; },
    removeAttribute(name) { delete this.attributes[name]; },
    focus: noop,
    showModal() { this.open = true; },
    close() { this.open = false; },
    querySelectorAll: () => [],
    addEventListener(type, handler) { handlers.set(type, handler); },
    dispatch(type, event) { if (!this.disabled) return handlers.get(type)?.(event); },
    click() { return this.dispatch('click'); },
    get valueAsNumber() { const value = Number(this.value); return this.value === '' || !Number.isFinite(value) ? NaN : value; },
    set valueAsNumber(value) { this.value = String(value); }
  };
}

function boot(t, platform, updateApi = false, options = {}) {
  const clock = t.mock.timers;
  clock.enable({ apis: ['setTimeout', 'setInterval'] });
  const elements = new Map();
  const requests = [];
  const details = { control: ['ntc', 'outputs', 'curves'], settings: ['logs', 'ota', 'wifi', 'updates'] };
  const ports = Object.fromEntries(['fan_a', 'fan_b', 'pump', 'ntc'].map(portTarget => [portTarget, {
    ...element('button'), dataset: { portTarget }
  }]));
  const links = Object.fromEntries(['curves', 'logs', 'updates', 'ota'].map(openDetail => [openDetail, {
    ...element('button'), dataset: { openDetail }, closest: () => ({ id: openDetail === 'curves' ? 'view-control' : 'view-settings' })
  }]));
  const document = {
    getElementById(id) {
      if (!elements.has(id)) {
        const node = element();
        const panels = details[id.slice('view-'.length)];
        if (id.startsWith('view-') && panels) {
          node.querySelectorAll = selector => selector === '[data-detail]'
            ? panels.map(name => this.querySelector(`#${id} [data-detail="${name}"]`)) : [];
        }
        elements.set(id, node);
      }
      return elements.get(id);
    },
    createElement: element,
    body: element('body'),
    documentElement: element('html'),
    querySelector(selector) {
      const match = selector.match(/^#view-(\w+) \[data-detail="(\w+)"\]$/);
      if (!match || !details[match[1]]?.includes(match[2])) return null;
      const detail = this.getElementById(match[2] === 'ntc' ? 'temperature-settings' : `detail-${match[2]}`);
      detail.dataset.detail = match[2];
      return detail;
    },
    querySelectorAll(selector) {
      if (selector === '[data-port-target]') return Object.values(ports);
      if (selector === '[data-open-detail]') return Object.values(links);
      return [];
    }
  };
  const window = { location: { search: '?pageId=test-page' }, scrollTo: noop, thermoCurveEditor: { create: () => element('div') } };
  // 自动连接在首帧后再启动；只有显式开启 rAF 的用例才模拟真实 WebView，避免启动扫描打乱既有断言。
  if (options.autoConnect) window.requestAnimationFrame = callback => { callback(); return 1; };
  if (platform === 'android') {
    window.AndroidBridge = {
      updateApiVersion: () => updateApi ? 1 : 0,
      wifiApiVersion: () => 1,
      systemApiVersion: () => 1,
      invoke(action, payload, id) { requests.push({ action, payload: JSON.parse(payload), id }); }
    };
  } else {
    window.webkit = { messageHandlers: { thermo: {
      postMessage({ action, payload, id }) { requests.push({ action, payload: { ...payload }, id }); }
    } } };
  }
  runInNewContext(app, {
    window, document, btoa, TextEncoder, setTimeout, clearTimeout, setInterval, clearInterval,
    getComputedStyle: () => ({ getPropertyValue: () => '26px' })
  }, { filename: 'mobile/web/app.js' });

  if (!options.autoConnect) window.thermoNativeEvent('deviceFound', device);
  const get = document.getElementById;
  const [row] = get('device-list').children;
  const button = row.children.find(node => node.tag === 'button');
  return {
    clickConnect: () => button.click(),
    get,
    bridge: window.thermoBridge,
    openPort: port => ports[port].click(),
    openDetail: detail => links[detail].click(),
    tabs: window.thermoTabs,
    toggleHotspot(enabled) {
      const input = get('wifi-toggle');
      if (input.disabled) return;
      input.checked = enabled;
      return input.dispatch('change', { currentTarget: input });
    },
    selectImage() {
      const image = { name: 'update.bin', size: 1, arrayBuffer: async () => new Uint8Array([0xe9]).buffer };
      get('firmware-file').dispatch('change', { target: { files: [image] } });
    },
    take(action) {
      const request = requests.shift();
      assert.equal(request?.action, action);
      return request;
    },
    next(action, payload = {}) {
      const request = this.take(action);
      assert.deepEqual(request.payload, payload);
      return request.id;
    },
    label: () => get('connection-label').textContent,
    notice: get('error-notice'),
    requests,
    reply: window.thermoNativeResult,
    emit: window.thermoNativeEvent,
    // 等待网页 VM 的微任务（包括文件读取完成后的回调）在下一轮事件循环前跑完。
    async advance(ms) { clock.tick(ms); await new Promise(resolve => setImmediate(resolve)); }
  };
}

function expectConnect(request) {
  assert.equal(request?.action, 'connect');
  assert.deepEqual(request.payload, { id: device.id });
  assert.ok(request.id);
  return request.id;
}

function finishConnect(page, id, connectedDevice = device) {
  page.reply(id, true, {});
  page.emit('connected', connectedDevice);
}

test('Android：点击后显示连接中，104 秒后仍可连接成功', async t => {
  const page = boot(t, 'android');
  const connecting = page.clickConnect();
  const id = expectConnect(page.requests[0]);
  assert.equal(page.label(), '连接中…');

  await page.advance(104_000);
  assert.equal(page.label(), '连接中…');
  assert.equal(page.notice.hidden, true);

  finishConnect(page, id);
  await connecting;
  assert.equal(page.label(), '蓝牙已连接');
  assert.equal(page.notice.hidden, true);
});

for (const [stage, delay, message] of [
  ['系统配对', 60_000, '蓝牙配对超时，请确认手机上的配对提示后重试。'],
  ['GATT 服务发现', 105_000, '蓝牙连接或服务发现超时，请重新连接。']
]) {
  test(`Android：保留${stage}超时原文，恢复未连接并允许重试`, async t => {
    const page = boot(t, 'android');
    const connecting = page.clickConnect();
    const id = expectConnect(page.requests[0]);
    await page.advance(delay);
    assert.equal(page.notice.hidden, true);
    assert.equal(page.label(), '连接中…');

    // 只送请求回执，不送另一个原生 error 事件，避免它掩盖桥接超时回归。
    page.reply(id, false, message);
    await connecting;
    assert.equal(page.label(), '未连接');
    assert.equal(page.notice.hidden, false);
    assert.equal(page.notice.textContent, message);

    const retry = page.clickConnect();
    const retryId = expectConnect(page.requests[1]);
    assert.notEqual(retryId, id);
    assert.equal(page.label(), '连接中…');
    assert.equal(page.notice.hidden, true);
    finishConnect(page, retryId);
    await retry;
    assert.equal(page.label(), '蓝牙已连接');
  });
}

for (const [platform, name, deadline] of [
  ['android', 'Android', 120_000],
  ['ios', 'iOS', 20_000]
]) {
  test(`${name}：原生无回执时在 ${deadline / 1000} 秒触发网页兜底超时`, async t => {
    const page = boot(t, platform);
    const connecting = page.clickConnect();
    expectConnect(page.requests[0]);

    await page.advance(deadline - 1);
    assert.equal(page.notice.hidden, true);
    await page.advance(1);
    assert.equal(page.notice.hidden, false);
    assert.equal(page.notice.textContent, bridgeTimeout);
    await connecting;
  });
}

const wifiOff = { enabled: false, apActive: false };
const wifiOn = { enabled: true, apActive: true, ssid: 'Thermo-Test', password: '01234567', apIpv4: '192.168.4.1' };
const legacySta = { connected: true, ipv4: '192.168.1.25' };

function sendStatus(page, wifi, ota, extra = {}) {
  page.emit('status', { schemaVersion: 1, wifi, ota, ...extra });
  page.reply(page.next('readStatus'), true, {});
}

function defaultConfig() {
  return {
    schemaVersion: 1, deviceName: '温控器', overTempC: 90, ntcSupplyMv: 3300,
    outputs: ['fan_a', 'fan_b', 'pump'].map(id => ({ id, mode: 'four_wire', frequencyHz: 25000, minStartPercent: id === 'pump' ? 30 : 25, ppr: 2 })),
    groups: [
      { id: 'fan_group', outputs: ['fan_a', 'fan_b'], tachOutput: 'fan_a', curve: [[25, 0], [35, 25], [60, 100]] },
      { id: 'pump_group', outputs: ['pump'], tachOutput: 'pump', curve: [[25, 0], [35, 30], [60, 100]] }
    ]
  };
}

async function openConnection(page, wifi, connectedDevice = device, config = defaultConfig(), outputSetup = {}) {
  const connecting = page.clickConnect();
  finishConnect(page, page.next('connect', { id: device.id }), connectedDevice);
  sendStatus(page, wifi);
  page.reply(page.next('readConfig'), true, config);
  await page.advance(0);
  page.reply(page.next('loadOutputSetup', { deviceId: connectedDevice.id }), true, { outputs: outputSetup });
  await connecting;
  await page.advance(0);
  assert.deepEqual(page.requests, []);
}

test('设备已开启热点：连接只读状态，不主动启停；断开后清除凭据', async t => {
  const page = boot(t, 'android');
  assert.equal(page.get('wifi-toggle').disabled, true);
  await openConnection(page, wifiOn);
  assert.equal(page.bridge.sendWifi, undefined);
  assert.equal(page.bridge.protocol.wifi, undefined);
  assert.equal(page.get('wifi-toggle').checked, true);
  assert.equal(page.get('wifi-state').textContent, '热点已开启');
  assert.equal(page.get('wifi-ap-password').textContent, '01234567');
  page.emit('disconnected', {});
  page.emit('status', { schemaVersion: 1, wifi: wifiOn });
  assert.equal(page.get('wifi-toggle').disabled, true);
  assert.equal(page.get('wifi-ap-password').textContent, '—');
});

test('设备热点启停：以 enabled 回显设置，以 apActive 确认结果', async t => {
  const page = boot(t, 'android');
  await openConnection(page, wifiOff);
  const toggle = page.get('wifi-toggle');
  const starting = page.toggleHotspot(true);
  assert.equal(toggle.checked, false);
  assert.equal(toggle.disabled, true);
  page.reply(page.next('setWifiHotspot', { enabled: true }), true, {});
  await page.advance(0);
  sendStatus(page, { enabled: true, apActive: false });
  await page.advance(0);
  assert.equal(toggle.checked, true);
  assert.equal(toggle.disabled, true);
  assert.equal(page.get('wifi-hotspot').hidden, true);
  assert.notEqual(page.get('toast').textContent, '设备热点已开启');
  await page.advance(400);
  sendStatus(page, wifiOn);
  await starting;
  assert.equal(toggle.checked, true);
  assert.equal(toggle.disabled, false);
  assert.equal(page.get('toast').textContent, '设备热点已开启');

  const stopping = page.toggleHotspot(false);
  assert.equal(toggle.checked, true);
  page.reply(page.next('setWifiHotspot', { enabled: false }), true, {});
  await page.advance(0);
  sendStatus(page, wifiOff);
  await stopping;
  assert.equal(toggle.checked, false);
  assert.equal(page.get('wifi-hotspot').hidden, true);
  assert.equal(page.get('toast').textContent, '设备热点已关闭');
});

test('热点失败：ATT 拒绝不改变开关；运行错误不显示热点凭据', async t => {
  const page = boot(t, 'android');
  await openConnection(page, wifiOff);
  const denied = page.toggleHotspot(true);
  page.reply(page.next('setWifiHotspot', { enabled: true }), false, 'GATT 写入失败');
  await denied;
  assert.equal(page.notice.textContent, 'GATT 写入失败');
  assert.equal(page.get('wifi-toggle').checked, false);
  assert.equal(page.get('wifi-state').textContent, '热点已关闭');
  assert.deepEqual(page.requests, []);

  const failed = page.toggleHotspot(true);
  page.reply(page.next('setWifiHotspot', { enabled: true }), true, {});
  await page.advance(0);
  sendStatus(page, { enabled: true, apActive: false, error: 'wifi_config_failed' });
  await failed;
  assert.match(page.notice.textContent, /热点启动失败/);
  assert.equal(page.get('wifi-toggle').checked, true);
  assert.equal(page.get('wifi-toggle').disabled, false);
  assert.equal(page.get('wifi-hotspot').hidden, true);
});

test('旧固件只有 STA 地址时不启用 OTA，应用已移除蓝牙上传', async t => {
  const page = boot(t, 'android');
  await openConnection(page, legacySta, { ...device, bleOta: true });
  page.selectImage();
  assert.equal(page.get('wifi-toggle').disabled, true);
  assert.equal(page.get('ota-button').disabled, true);
  assert.deepEqual(page.requests, []);
  assert.equal(page.bridge.uploadFirmwareBle, undefined);
  assert.doesNotMatch(html, /name="ota-transport"/);
});

test('Android Wi-Fi OTA 只使用 ESP 回读的 AP 地址和新令牌', async t => {
  const page = boot(t, 'android');
  await openConnection(page, { ...wifiOn, ...legacySta });
  page.selectImage();
  assert.match(page.get('ota-address').textContent, /192\.168\.4\.1/);
  const uploading = page.get('ota-button').click();
  await page.advance(0);
  page.reply(page.next('authorizeOTA'), true, {});
  await page.advance(0);
  sendStatus(page, { ...wifiOn, ...legacySta }, { uploadToken: 'new-token' });
  await page.advance(0);
  page.reply(page.next('uploadFirmware', { ipv4: wifiOn.apIpv4, fileName: 'update.bin', base64: '6Q==', token: 'new-token' }), true, {});
  await uploading;
  assert.deepEqual(page.requests, []);
});

test('Android Wi-Fi OTA：授权后热点关闭，不回退旧 STA 地址', async t => {
  const page = boot(t, 'android');
  await openConnection(page, { ...wifiOn, ...legacySta });
  page.selectImage();
  const uploading = page.get('ota-button').click();
  await page.advance(0);
  page.reply(page.next('authorizeOTA'), true, {});
  await page.advance(0);
  sendStatus(page, { ...wifiOff, ...legacySta }, { uploadToken: 'new-token' });
  await uploading;
  assert.match(page.get('ota-result').textContent, /设备热点状态已变化/);
  assert.equal(page.get('ota-button').disabled, true);
  assert.deepEqual(page.requests, []);
});

test('iOS 可控制热点，但没有未验证的 OTA 路由', async t => {
  const page = boot(t, 'ios');
  await openConnection(page, wifiOn);
  assert.equal(page.get('wifi-toggle').checked, true);
  assert.equal(page.get('firmware-file').disabled, true);
  assert.equal(page.get('ota-button').disabled, true);
  assert.match(page.get('ota-hint').textContent, /iOS 应用不支持固件升级/);
  const stopping = page.toggleHotspot(false);
  page.reply(page.next('setWifiHotspot', { enabled: false }), true, {});
  await page.advance(0);
  sendStatus(page, wifiOff);
  await stopping;
  assert.equal(page.get('wifi-toggle').checked, false);
});


test('接口列表和主板图保留 J4 入口，温度探头从调速进入二级页', t => {
  const page = boot(t, 'android');
  assert.doesNotMatch(html, /data-open-detail="(?:ntc|outputs)"/);
  assert.match(html, /id="view-control"[\s\S]+id="temperature-settings"[\s\S]+id="view-settings"/);
  page.tabs.show('control');
  page.openPort('ntc');
  assert.equal(page.tabs.current(), 'control');
  assert.equal(page.get('temperature-settings').hidden, false);
  assert.equal(page.get('detail-outputs').hidden, true);
  assert.equal(page.tabs.back(), true);
  assert.equal(page.get('temperature-settings').hidden, true);
});

function outputField(page, index) {
  const editor = page.get('outputs-editor');
  assert.equal(editor.children.length, 1);
  const [card] = editor.children;
  const [grid] = card.children;
  // 顺序：负载接线、第三条线功能、特殊接线方式、负载控制方式、并联接口、PWM 频率、最小启动占空比、测速 PPR、满速转速。
  const [field] = grid.children[index].children;
  return field;
}

function curvePorts(page) {
  return page.get('groups-editor').children.flatMap(card =>
    card.children[2].children.map(check => check.children[1].textContent));
}

test('曲线只显示设备确认的接口，保存单个接口不提交其他接口草稿', async t => {
  const page = boot(t, 'android');
  await openConnection(page, wifiOff);
  page.tabs.show('control');
  page.openDetail('curves');
  assert.deepEqual(curvePorts(page), []);
  assert.equal(page.get('curves-empty').hidden, false);
  assert.equal(page.get('save-curves-button').disabled, true);
  page.tabs.back();
  page.openPort('fan_b');
  assert.equal(page.get('outputs-title').textContent, '风扇 B 设置');
  const draft = outputField(page, 6);
  draft.valueAsNumber = 60;
  draft.dispatch('input');
  page.tabs.back();
  page.openPort('fan_a');
  assert.equal(page.get('outputs-title').textContent, '风扇 A 设置');
  const rejected = page.get('save-config-button-bottom').click();
  page.reply(page.next('saveConfig', { config: defaultConfig() }), false, '设备拒绝配置');
  await rejected;
  assert.deepEqual(curvePorts(page), []);
  assert.deepEqual(page.requests, []);

  const saving = page.get('save-config-button-bottom').click();
  const write = page.take('saveConfig');
  assert.deepEqual(write.payload.config, defaultConfig());
  page.reply(write.id, true, {});
  await page.advance(0);
  assert.deepEqual(curvePorts(page), []);
  page.reply(page.next('saveOutputSetup', { deviceId: device.id, outputs: { fan_a: '["four_wire",25000,25,2]' } }), true, {});
  assert.deepEqual(curvePorts(page), []);
  page.reply(page.next('readConfig'), true, defaultConfig());
  await saving;
  page.tabs.back();
  page.openDetail('curves');
  assert.deepEqual(curvePorts(page), ['风扇 A']);
  assert.equal(page.get('curves-empty').hidden, true);
  assert.equal(page.get('save-curves-button').disabled, false);

  const curves = page.get('save-curves-button').click();
  page.reply(page.next('saveConfig', { config: defaultConfig() }), true, {});
  await curves;
  page.emit('disconnected', {});
  await openConnection(page, wifiOff, device, defaultConfig(), { fan_a: '["four_wire",25000,25,2]' });
  assert.deepEqual(curvePorts(page), ['风扇 A']);
});

test('单口 PWM 频率改变时单独分组，并保留原组其他接口及其曲线', async t => {
  const page = boot(t, 'android');
  await openConnection(page, wifiOff);
  page.tabs.show('control');
  page.openPort('fan_b');
  const field = outputField(page, 5);
  field.valueAsNumber = 18000;
  field.dispatch('input');
  const saving = page.get('save-config-button-bottom').click();
  const write = page.take('saveConfig');
  const expected = defaultConfig();
  expected.outputs[1].frequencyHz = 18000;
  const originalGroup = expected.groups[0];
  originalGroup.outputs = ['fan_a'];
  expected.groups.push({ id: 'fan_b_group', outputs: ['fan_b'], tachOutput: null, curve: originalGroup.curve });
  assert.deepEqual(write.payload.config, expected);
  page.reply(write.id, true, {});
  await page.advance(0);
  page.reply(page.next('saveOutputSetup', { deviceId: device.id, outputs: { fan_b: '["four_wire",18000,25,2]' } }), true, {});
  page.reply(page.next('readConfig'), true, expected);
  await saving;
  assert.deepEqual(curvePorts(page), ['风扇 B']);
});

test('曲线更改只应用到已完成接线的同组接口', async t => {
  const page = boot(t, 'android');
  const expected = defaultConfig();
  await openConnection(page, wifiOff, device, expected, { fan_a: '["four_wire",25000,25,2]' });
  page.tabs.show('control');
  page.openDetail('curves');
  const [group] = page.get('groups-editor').children;
  const speedInput = group.children[3].children[0];
  speedInput.value = '';
  speedInput.dispatch('change');
  const saving = page.get('save-curves-button').click();
  const write = page.take('saveConfig');
  expected.groups[0].outputs = ['fan_a'];
  expected.groups[0].tachOutput = null;
  const fanB = { ...expected.groups[0], id: 'fan_b_group', outputs: ['fan_b'] };
  assert.deepEqual(write.payload.config, { ...expected, groups: [expected.groups[0], fanB, expected.groups[1]] });
  page.reply(write.id, true, {});
  await saving;
});

test('日志页读取并导出同一份文本，OTA 授权失败仅写入阶段', async t => {
  const page = boot(t, 'android');
  await openConnection(page, wifiOn);
  page.selectImage();
  const uploading = page.get('ota-button').click();
  await page.advance(0);
  page.reply(page.next('authorizeOTA'), false, '授权响应失败');
  await uploading;
  assert.match(page.get('ota-result').textContent, /设置 → 诊断日志/);
  page.openDetail('logs');
  page.reply(page.next('loadAppLogs'), true, { text: '原生诊断：设备已连接' });
  await page.advance(0);
  const text = page.get('logs-text').textContent;
  assert.match(text, /原生诊断：设备已连接/);
  assert.match(text, /申请设备授权失败/);
  assert.doesNotMatch(text, /01234567|update\.bin/);
  const exporting = page.get('export-logs').click();
  const exportId = page.next('exportAppLogs', { text });
  await page.advance(21_000);
  assert.equal(page.get('export-logs').disabled, true);
  assert.equal(page.notice.hidden, true);
  page.reply(exportId, true, {});
  await exporting;
  assert.equal(page.get('export-logs').disabled, false);
});

test('Android：启动自动检查并串行下载 APK/HTML，选择下次打开会保留页面更新', async t => {
  const page = boot(t, 'android', true);
  const readyId = page.next('updatePageReady', { pageId: 'test-page' });
  page.reply(readyId, true, {
    configured: true, apkVersion: '1.1.6', apkCode: 7,
    htmlVersion: '1.1.6', htmlRevision: 7,
    apk: { version: '1.1.7', revision: 8, size: 8192, compatible: true, downloaded: false },
    html: { version: '1.1.7', revision: 8, size: 4096, compatible: true, downloaded: false }
  });
  await page.advance(0);

  const apkId = page.next('downloadUpdate', {
    pageId: 'test-page', kind: 'apk', revision: 8, version: '1.1.7', firmwareVersion: null
  });
  page.emit('updateProgress', { kind: 'apk', percent: 40 });
  // APK 的下载进度只出现在 APK 行内，不会落到下面的 HTML 行。
  assert.equal(page.get('apk-update-progress').value, 40);
  assert.equal(page.get('apk-update-progress-wrap').hidden, false);
  page.reply(apkId, true, {
    configured: true, apkVersion: '1.1.6', apkCode: 7,
    htmlVersion: '1.1.6', htmlRevision: 7,
    apk: { version: '1.1.7', revision: 8, size: 8192, compatible: true, downloaded: true },
    html: { version: '1.1.7', revision: 8, size: 4096, compatible: true, downloaded: false }
  });
  await page.advance(0);
  // 下载结束后收起本行进度条，避免残留“正在下载 APK”。
  assert.equal(page.get('apk-update-progress-wrap').hidden, true);

  const downloadId = page.next('downloadUpdate', {
    pageId: 'test-page', kind: 'html', revision: 8, version: '1.1.7', firmwareVersion: null
  });
  page.emit('updateProgress', { kind: 'html', percent: 40 });
  assert.equal(page.get('html-update-progress').value, 40);
  assert.equal(page.get('html-update-progress-wrap').hidden, false);
  page.reply(downloadId, true, {
    configured: true, apkVersion: '1.1.6', apkCode: 7,
    htmlVersion: '1.1.6', htmlRevision: 7,
    html: { version: '1.1.7', revision: 8, size: 4096, compatible: true, downloaded: true }
  });
  await page.advance(0);

  assert.equal(page.get('html-update-dialog').open, true);
  // 页面版本名不变、只递增修订号时也必须在摘要里显示修订，避免“同版本可更新”的困惑。
  assert.match(page.get('html-update-summary').textContent, /修订 8/);
  page.get('html-dialog-defer').click();
  const deferId = page.next('deferHtmlUpdate', { pageId: 'test-page' });
  page.reply(deferId, true, {});
  await page.advance(0);
  assert.equal(page.get('html-update-dialog').open, false);
  assert.equal(page.get('html-update-banner').hidden, true);
  assert.match(page.get('html-update-message').textContent, /下次打开/);
});

function touch(x, y) { return { clientX: x, clientY: y }; }
function touchEvent(x, y, type = 'move') {
  const point = touch(x, y);
  const event = { cancelable: true, preventDefault: noop, isPrimary: true, button: 0, pointerType: 'touch' };
  if (type === 'start') { event.touches = [point]; event.target = null; }
  else if (type === 'end') { event.touches = []; event.changedTouches = [point]; }
  else { event.touches = [point]; }
  return event;
}

test('横向拖动跟手：两页同步平移，松手超阈值后补完切页且收尾无残留样式', async t => {
  const page = boot(t, 'android');
  const surface = page.get('top');
  surface.dispatch('touchstart', touchEvent(320, 200, 'start'));
  surface.dispatch('touchmove', touchEvent(200, 205));
  // 拖动期间：目标页可见且从右侧同步进入，当前页跟手。
  assert.equal(page.get('view-control').hidden, false);
  assert.match(page.get('view-device').style.transform, /translate3d\(-120px,0,0\)/);
  assert.match(page.get('view-control').style.transform, /translate3d\(240px,0,0\)/);
  assert.equal(page.tabs.current(), 'device');
  surface.dispatch('touchend', touchEvent(200, 205, 'end'));
  await page.advance(400);
  assert.equal(page.tabs.current(), 'control');
  assert.equal(page.get('view-control').hidden, false);
  assert.equal(page.get('view-device').hidden, true);
  assert.equal(page.get('view-device').style.transform, '');
  assert.equal(page.get('view-control').style.transform, '');
});

test('横向拖动未达阈值回弹且不切换视图；首末页不越界', async t => {
  const page = boot(t, 'android');
  const surface = page.get('top');
  surface.dispatch('touchstart', touchEvent(320, 200, 'start'));
  surface.dispatch('touchmove', touchEvent(290, 202));
  assert.equal(page.get('view-control').hidden, false);
  surface.dispatch('touchend', touchEvent(290, 202, 'end'));
  await page.advance(400);
  assert.equal(page.tabs.current(), 'device');
  assert.equal(page.get('view-control').hidden, true);
  assert.equal(page.get('view-device').style.transform, '');
  // 首页向右滑：没有相邻页，只做阻尼并回弹。
  surface.dispatch('touchstart', touchEvent(120, 200, 'start'));
  surface.dispatch('touchmove', touchEvent(200, 201));
  assert.match(page.get('view-device').style.transform, /translate3d\(24px,0,0\)/);
  assert.equal(page.get('view-control').hidden, true);
  surface.dispatch('touchend', touchEvent(200, 201, 'end'));
  await page.advance(400);
  assert.equal(page.tabs.current(), 'device');
  assert.equal(page.get('view-device').style.transform, '');
});

test('滑动一半时底部导航激活态跟手，松手后落到目标页并清掉临时样式', async t => {
  const page = boot(t, 'android');
  const surface = page.get('top');
  surface.dispatch('touchstart', touchEvent(320, 200, 'start'));
  // dx = -120，页宽 360 → 进度 1/3：当前页高亮衰减、目标页高亮渐入。
  surface.dispatch('touchmove', touchEvent(200, 205));
  const fromTab = page.get('tab-device');
  const toTab = page.get('tab-control');
  const alpha = tab => Number.parseFloat(tab.style.backgroundColor.split(',')[3]);
  assert.match(fromTab.style.backgroundColor, /^rgba\(150,235,196,/);
  assert.match(toTab.style.backgroundColor, /^rgba\(150,235,196,/);
  assert.ok(alpha(fromTab) > alpha(toTab));
  assert.ok(alpha(toTab) > 0);
  assert.notEqual(toTab.style.color, 'rgb(162,178,188)');
  surface.dispatch('touchend', touchEvent(200, 205, 'end'));
  await page.advance(400);
  assert.equal(page.tabs.current(), 'control');
  assert.equal(toTab.getAttribute('aria-selected'), 'true');
  assert.equal(fromTab.getAttribute('aria-selected'), 'false');
  assert.equal(fromTab.style.backgroundColor, '');
  assert.equal(toTab.style.backgroundColor, '');
  assert.equal(fromTab.style.color, '');
});

test('滑动未达标回弹时底部导航高亮回到原页', async t => {
  const page = boot(t, 'android');
  const surface = page.get('top');
  surface.dispatch('touchstart', touchEvent(320, 200, 'start'));
  surface.dispatch('touchmove', touchEvent(290, 202));
  const fromTab = page.get('tab-device');
  const toTab = page.get('tab-control');
  assert.match(toTab.style.backgroundColor, /^rgba\(150,235,196,/);
  surface.dispatch('touchend', touchEvent(290, 202, 'end'));
  await page.advance(400);
  assert.equal(page.tabs.current(), 'device');
  assert.equal(fromTab.getAttribute('aria-selected'), 'true');
  assert.equal(fromTab.style.backgroundColor, '');
  assert.equal(toTab.style.backgroundColor, '');
});

test('热点标题行使用滑块开关，#wifi-toggle 仍是唯一状态源', () => {
  assert.match(html, /id="wifi-state"[\s\S]*class="switch"[\s\S]*id="wifi-toggle"[^>]*role="switch"/);
  assert.match(html, /class="switch-track"/);
  assert.doesNotMatch(html, /class="wifi-switch"/);
});

test('APK 与 HTML 更新行互不影响：检查/下载只重绘被点击的行', async t => {
  const page = boot(t, 'android', true);
  const readyId = page.next('updatePageReady', { pageId: 'test-page' });
  page.reply(readyId, true, {
    configured: true, apkVersion: '1.1.12', apkCode: 13, htmlVersion: '1.1.12', htmlRevision: 13,
    apk: null, html: null
  });
  await page.advance(0);
  assert.equal(page.get('apk-update-summary').textContent, '当前没有可用更新。');
  assert.equal(page.get('html-update-summary').textContent, '当前没有可用更新。');

  page.get('apk-check').click();
  assert.equal(page.get('apk-check-label').textContent, '检查中…');
  assert.equal(page.get('html-check-label').textContent, '检查页面更新');
  assert.match(page.get('apk-update-summary').textContent, /正在检查 APK 更新/);
  assert.equal(page.get('html-update-summary').textContent, '当前没有可用更新。');
  const checkId = page.next('checkUpdates', { pageId: 'test-page', firmwareVersion: null });
  page.reply(checkId, true, {
    configured: true, apkVersion: '1.1.12', apkCode: 13, htmlVersion: '1.1.12', htmlRevision: 13,
    apk: { version: '1.1.13', revision: 14, size: 8192, compatible: true, downloaded: false },
    html: { version: '1.1.13', revision: 14, size: 4096, compatible: true, downloaded: false }
  });
  await page.advance(0);
  // 只自动下载被点击的 APK；HTML 行保持原显示，不闪成“发现版本”。
  assert.equal(page.get('html-update-summary').textContent, '当前没有可用更新。');
  assert.equal(page.get('html-check-label').textContent, '检查页面更新');
  assert.match(page.get('apk-update-summary').textContent, /正在下载 APK/);
  const downloadId = page.next('downloadUpdate', {
    pageId: 'test-page', kind: 'apk', revision: 14, version: '1.1.13', firmwareVersion: null
  });
  page.reply(downloadId, true, {
    configured: true, apkVersion: '1.1.12', apkCode: 13, htmlVersion: '1.1.12', htmlRevision: 13,
    apk: { version: '1.1.13', revision: 14, size: 8192, compatible: true, downloaded: true },
    html: { version: '1.1.13', revision: 14, size: 4096, compatible: true, downloaded: false }
  });
  await page.advance(0);
  assert.match(page.get('apk-update-summary').textContent, /已下载/);
  assert.equal(page.get('html-update-summary').textContent, '当前没有可用更新。');
});

test('风扇设置长说明收进标题「?」气泡，气泡位置夹在视口内，不再内联 field-hint', async t => {
  const page = boot(t, 'android');
  await openConnection(page, wifiOff);
  page.tabs.show('control');
  page.openPort('fan_a');
  const card = page.get('outputs-editor').children[0];
  const [grid] = card.children;
  const frequency = grid.children[5];
  // 输入框仍是第一个子节点，标题行与气泡排在后面。
  assert.equal(frequency.children[0].tag, 'input');
  const head = frequency.children[1];
  assert.equal(head.children[1].className, 'hint-button');
  const bubble = frequency.children[2];
  assert.equal(bubble.className, 'hint-bubble');
  assert.equal(bubble.hidden, true);
  // 模拟左列字段：按钮在屏幕左半区，300px 气泡若仍按 right:0 会向左越界；
  // 断言换算回宿主的坐标等于把视口 left 夹到 8px 后的结果（8 - host.left 20 = -12）。
  frequency.rect = { left: 20, right: 220, top: 300, bottom: 380, width: 200, height: 80 };
  head.rect = { left: 20, right: 220, top: 300, bottom: 332, width: 200, height: 32 };
  head.children[1].rect = { left: 150, right: 182, top: 300, bottom: 332, width: 32, height: 32 };
  bubble.rect = { left: 0, right: 300, top: 0, bottom: 80, width: 300, height: 80 };
  head.children[1].click();
  assert.equal(bubble.hidden, false);
  assert.match(bubble.textContent, /25 kHz/);
  // 气泡按视口夹取位置，不能只靠 right:0 贴着左列字段、跑到屏幕外。
  assert.equal(bubble.style.right, 'auto');
  assert.equal(bubble.style.left, '-12px');
  assert.equal(bubble.style.top, '38px');
  head.children[1].click();
  assert.equal(bubble.hidden, true);
  // 负载接线同样有「?」说明（三线时右侧再出现第三条线功能）。
  const wiring = grid.children[0];
  const wiringHead = wiring.children[1];
  assert.equal(wiringHead.children[1].className, 'hint-button');
  wiringHead.children[1].click();
  const wiringBubble = wiring.children[2];
  assert.equal(wiringBubble.hidden, false);
  assert.match(wiringBubble.textContent, /两根线/);
  assert.match(wiringBubble.textContent, /三根线/);
  assert.match(wiringBubble.textContent, /四根线/);
  assert.match(wiringBubble.textContent, /特殊接线/);
  // 长说明按行渲染成多个 .hint-line，不再糊成一段。
  assert.ok(wiringBubble.children.length > 1);
  assert.ok(wiringBubble.children.every(node => node.className === 'hint-line'));
  assert.doesNotMatch(html, /field-hint/);
  assert.match(html, /id="fan-en-info"[^>]*>\?<\/button>/);
  assert.doesNotMatch(html, /id="device-name"|id="rename-button"/);
});

test('负载接线按线数选择：三线再选测速或 PWM，水泵三线只提供 PWM', async t => {
  const page = boot(t, 'android');
  await openConnection(page, wifiOff);
  page.tabs.show('control');

  // 风扇 A：两根线 / 三根线 / 四根线，选三线后右侧出现第三根线的用途。
  page.openPort('fan_a');
  let [grid] = page.get('outputs-editor').children[0].children;
  let [lineField, thirdField] = grid.children;
  const fanLine = lineField.children[0];
  const fanThird = thirdField.children[0];
  assert.deepEqual(fanLine.children.map(option => option.value), ['two', 'three', 'four', 'special']);
  assert.equal(thirdField.hidden, true);
  fanLine.value = 'three';
  fanLine.dispatch('change');
  assert.equal(thirdField.hidden, false);
  assert.deepEqual(fanThird.children.map(option => option.value), ['tach', 'pwm']);
  assert.equal(fanThird.value, 'tach');
  fanThird.value = 'pwm';
  fanThird.dispatch('change');
  const wiringNote = page.get('outputs-editor').children[0].children[1];
  assert.match(wiringNote.textContent, /三线·PWM/);
  assert.match(wiringNote.textContent, /第 4 脚/);

  // 水泵：三线没有 FG 测速通道，第三根线只能是 PWM。
  page.tabs.back();
  page.openPort('pump');
  [grid] = page.get('outputs-editor').children[0].children;
  [lineField, thirdField] = grid.children;
  const pumpLine = lineField.children[0];
  const pumpThird = thirdField.children[0];
  assert.deepEqual(pumpLine.children.map(option => option.value), ['two', 'three', 'four', 'special']);
  assert.equal(thirdField.hidden, true);
  pumpLine.value = 'three';
  pumpLine.dispatch('change');
  assert.equal(thirdField.hidden, false);
  assert.deepEqual(pumpThird.children.map(option => option.value), ['pwm']);
  const saving = page.get('save-config-button-bottom').click();
  const write = page.take('saveConfig');
  assert.equal(write.payload.config.outputs[2].mode, 'independent_pwm');
  page.reply(write.id, true, {});
  await page.advance(0);
  page.reply(page.next('saveOutputSetup', { deviceId: device.id, outputs: { pump: '["independent_pwm",25000,30,2]' } }), true, {});
  page.reply(page.next('readConfig'), true, write.payload.config);
  await saving;
});

// 原生 startScan() 内部会先 stopScan()：真实序列是先 scanning:false 再 scanning:true，
// 自动连接不能把前一个 false 当成“扫描结束”，否则一启动就自我终止。
function autoScanStarted(page) {
  page.emit('scanState', { scanning: false });
  page.emit('scanState', { scanning: true });
}

async function finishAutoConnect(page, connectedDevice = device) {
  const connectId = expectConnect(page.take('connect'));
  page.reply(connectId, true, {});
  page.emit('connected', connectedDevice);
  sendStatus(page, wifiOff);
  page.reply(page.next('readConfig'), true, defaultConfig());
  await page.advance(0);
  page.reply(page.next('loadOutputSetup', { deviceId: connectedDevice.id }), true, { outputs: {} });
  await page.advance(0);
}

test('App 打开后自动扫描并连接，成功后不再重复扫描', async t => {
  const page = boot(t, 'android', false, { autoConnect: true });
  // 首帧回调触发自动扫描；连接过程中显示“正在自动连接…”。
  const scanId = page.next('scan', {});
  assert.equal(page.label(), '正在自动连接…');
  assert.equal(page.get('auto-connect-status').hidden, false);
  page.reply(scanId, true, {});
  await page.advance(0);
  // 真实原生事件顺序：先 false 再 true；此时自动连接仍在进行，扫描按钮允许手动接管。
  autoScanStarted(page);
  assert.equal(page.label(), '正在自动连接…');
  assert.equal(page.get('auto-connect-status').hidden, false);
  assert.equal(page.get('scan-button').disabled, false);
  page.emit('deviceFound', device);
  // 只发现一台设备时也要等“收集窗口”结束再连，不能收到第一条广播就立刻连。
  await page.advance(1199);
  assert.equal(page.requests.filter(item => item.action === 'connect').length, 0);
  await page.advance(1);
  await finishAutoConnect(page);
  assert.equal(page.label(), '蓝牙已连接');
  assert.equal(page.get('auto-connect-status').hidden, true);
  // 自动连接定时器已取消：跨过 15 秒超时点也不会再发扫描/停止扫描请求。
  await page.advance(15_100);
  assert.equal(page.requests.filter(item => item.action === 'scan' || item.action === 'stopScan').length, 0);
});

test('自动连接多设备时不擅自连接，提示用户在列表中选择', async t => {
  const page = boot(t, 'android', false, { autoConnect: true });
  const scanId = page.next('scan', {});
  page.reply(scanId, true, {});
  await page.advance(0);
  autoScanStarted(page);
  page.emit('deviceFound', device);
  page.emit('deviceFound', { id: 'BB:CC:DD:EE:FF:00', name: '测试温控器 2' });
  await page.advance(1200);
  // 结束自动连接、停止自动扫描，不替用户挑设备。
  page.reply(page.next('stopScan', {}), true, {});
  await page.advance(0);
  assert.equal(page.requests.filter(item => item.action === 'connect').length, 0);
  assert.equal(page.get('auto-connect-status').hidden, false);
  assert.match(page.get('auto-connect-status').textContent, /2 台温控器/);
  assert.equal(page.label(), '未连接');
});

test('自动连接 15 秒未发现设备时停止扫描并提示手动重试', async t => {
  const page = boot(t, 'android', false, { autoConnect: true });
  const scanId = page.next('scan', {});
  page.reply(scanId, true, {});
  autoScanStarted(page);
  await page.advance(15_000);
  page.reply(page.next('stopScan', {}), true, {});
  await page.advance(0);
  assert.equal(page.label(), '未连接');
  assert.equal(page.get('auto-connect-status').hidden, false);
  assert.match(page.get('auto-connect-status').textContent, /自动连接未发现温控器/);
});

test('自动连接扫描失败不弹错误横幅，只保留手动重试提示', async t => {
  const page = boot(t, 'android', false, { autoConnect: true });
  const scanId = page.next('scan', {});
  page.reply(scanId, false, '蓝牙权限未授予');
  await page.advance(0);
  assert.equal(page.label(), '未连接');
  assert.equal(page.notice.hidden, true);
  assert.match(page.get('auto-connect-status').textContent, /自动连接未开始/);
  // 失败后已清掉超时定时器，不会再补发停止扫描。
  await page.advance(15_100);
  assert.equal(page.requests.some(item => item.action === 'stopScan'), false);
});

test('自动连接权限被拒（原生 error 事件）时在面板内收尾，不弹红色横幅', async t => {
  const page = boot(t, 'android', false, { autoConnect: true });
  page.next('scan', {});
  // Android 权限拒绝不走桥接回执，只发 error 事件；scan Promise 会在兜底超时后才拒绝。
  page.emit('error', { message: '蓝牙权限未授予，无法扫描或连接设备。' });
  await page.advance(0);
  assert.equal(page.label(), '未连接');
  assert.equal(page.notice.hidden, true);
  assert.match(page.get('auto-connect-status').textContent, /自动连接未开始/);
  assert.match(page.get('auto-connect-status').textContent, /蓝牙权限未授予/);
  page.reply(page.next('stopScan', {}), true, {});
  await page.advance(15_100);
  assert.equal(page.requests.some(item => item.action === 'stopScan'), false);
});

test('找到设备后连接慢于 15 秒也不误报“未发现设备”', async t => {
  const page = boot(t, 'android', false, { autoConnect: true });
  const scanId = page.next('scan', {});
  page.reply(scanId, true, {});
  await page.advance(0);
  autoScanStarted(page);
  page.emit('deviceFound', device);
  await page.advance(1200);
  const connectId = expectConnect(page.take('connect'));
  // 系统配对/GATT 可能远超 15 秒；“未发现设备”超时必须已取消，连接中标签也不能被改成未连接。
  await page.advance(15_100);
  assert.equal(page.requests.some(item => item.action === 'stopScan'), false);
  page.reply(connectId, true, {});
  page.emit('connected', device);
  sendStatus(page, wifiOff);
  page.reply(page.next('readConfig'), true, defaultConfig());
  await page.advance(0);
  page.reply(page.next('loadOutputSetup', { deviceId: device.id }), true, { outputs: {} });
  await page.advance(0);
  assert.equal(page.label(), '蓝牙已连接');
});

test('手动断开后本次页面会话不再自动连接', async t => {
  const page = boot(t, 'android', false, { autoConnect: true });
  const scanId = page.next('scan', {});
  page.reply(scanId, true, {});
  await page.advance(0);
  autoScanStarted(page);
  page.emit('deviceFound', device);
  await page.advance(1200);
  await finishAutoConnect(page);
  const disconnecting = page.get('disconnect-button').click();
  page.reply(page.next('disconnect', {}), true, {});
  await disconnecting;
  page.emit('disconnected', {});
  await page.advance(0);
  page.emit('updateForeground', {});
  await page.advance(0);
  assert.equal(page.requests.filter(item => item.action === 'scan').length, 0);
  assert.equal(page.label(), '未连接');
});

test('只把一只风扇改成两线/三线时本地拦截并提示先统一频率与接线', async t => {
  const page = boot(t, 'android');
  await openConnection(page, wifiOff);
  page.tabs.show('control');
  page.openPort('fan_a');
  const [grid] = page.get('outputs-editor').children[0].children;
  const line = grid.children[0].children[0];
  line.value = 'three';
  line.dispatch('change');
  // 频率联动把风扇 A 改为 250 Hz；风扇 B 仍是 25000，保存会因频率不同被自动拆组，
  // 而共用 FAN_EN 要求两只风扇同组——本地先拦下，不能等设备返回 fan_en_group。
  page.get('save-config-button-bottom').click();
  await page.advance(0);
  assert.equal(page.requests.some(item => item.action === 'saveConfig'), false);
  assert.equal(page.notice.hidden, false);
  assert.match(page.notice.textContent, /共用同一路风扇电源/);
  assert.match(page.notice.textContent, /改成一致后一起保存/);
});

test('特殊接线：只接 PWM / PWM+测速 / 两口并用，保存时两个口同组同频', async t => {
  const page = boot(t, 'android');
  await openConnection(page, wifiOff);
  page.tabs.show('control');
  page.openPort('fan_a');
  const grid = () => page.get('outputs-editor').children[0].children[0];
  let fields = grid().children;
  const line = fields[0].children[0];
  const specialField = fields[2];
  const special = specialField.children[0];
  const controlField = fields[3];
  const partnerField = fields[4];
  assert.equal(specialField.hidden, true);
  assert.equal(controlField.hidden, true);

  line.value = 'special';
  line.dispatch('change');
  assert.equal(line.value, 'special');
  assert.equal(specialField.hidden, false);
  assert.equal(special.value, 'pwm');
  assert.equal(controlField.hidden, true);
  const firstSave = page.get('save-config-button-bottom').click();
  let write = page.take('saveConfig');
  assert.equal(write.payload.config.outputs[0].mode, 'independent_pwm');
  page.reply(write.id, true, {});
  await page.advance(0);
  let setup = page.take('saveOutputSetup');
  assert.equal(JSON.parse(setup.payload.outputs.fan_a)[5].kind, 'pwm');
  page.reply(setup.id, true, {});
  page.reply(page.next('readConfig'), true, write.payload.config);
  await firstSave;

  // 改成两口并用：控制/测速口是当前风扇 A，供电口选水泵。
  special.value = 'parallel';
  special.dispatch('change');
  assert.equal(controlField.hidden, false);
  assert.equal(partnerField.hidden, false);
  const control = controlField.children[0];
  const partner = partnerField.children[0];
  control.value = 'pwm_tach';
  control.dispatch('change');
  assert.deepEqual(partner.children.map(option => option.value), ['fan_b', 'pump']);
  partner.value = 'pump';
  partner.dispatch('change');

  const secondSave = page.get('save-config-button-bottom').click();
  write = page.take('saveConfig');
  const config = write.payload.config;
  assert.equal(config.outputs[0].mode, 'four_wire');
  assert.equal(config.outputs[2].mode, 'independent_pwm');
  assert.equal(config.outputs[0].frequencyHz, config.outputs[2].frequencyHz);
  const pairGroup = config.groups.find(group => group.outputs.includes('fan_a'));
  assert.deepEqual(pairGroup.outputs, ['fan_a', 'pump']);
  assert.equal(pairGroup.tachOutput, 'fan_a');
  page.reply(write.id, true, {});
  await page.advance(0);
  setup = page.take('saveOutputSetup');
  const fanRecord = JSON.parse(setup.payload.outputs.fan_a);
  const pumpRecord = JSON.parse(setup.payload.outputs.pump);
  assert.equal(fanRecord[5].kind, 'parallel');
  assert.deepEqual(fanRecord[5].pair, ['fan_a', 'pump']);
  assert.deepEqual(pumpRecord[5].pair, ['fan_a', 'pump']);
  page.reply(setup.id, true, {});
  page.reply(page.next('readConfig'), true, config);
  await secondSave;
  assert.match(page.get('toast').textContent, /并联接口已并入同一组/);
});

test('两口并用（无 PWM）只允许风扇 A+B；水泵不提供无 PWM 选项', async t => {
  const page = boot(t, 'android');
  await openConnection(page, wifiOff);
  page.tabs.show('control');
  const grid = () => page.get('outputs-editor').children[0].children[0];
  page.openPort('fan_a');
  let fields = grid().children;
  const line = fields[0].children[0];
  line.value = 'special';
  line.dispatch('change');
  fields = grid().children;
  const special = fields[2].children[0];
  special.value = 'parallel';
  special.dispatch('change');
  fields = grid().children;
  const control = fields[3].children[0];
  const partner = fields[4].children[0];
  control.value = 'none_pwm';
  control.dispatch('change');
  // 无 PWM 只能风扇 A + 风扇 B。
  assert.deepEqual(partner.children.map(option => option.value), ['fan_b']);

  // 水泵页面的负载控制方式里没有“无 PWM”这一项。
  page.tabs.back();
  page.openPort('pump');
  fields = grid().children;
  const pumpLine = fields[0].children[0];
  pumpLine.value = 'special';
  pumpLine.dispatch('change');
  fields = grid().children;
  const pumpControl = fields[3].children[0];
  assert.deepEqual(pumpControl.children.map(option => option.value), ['pwm', 'pwm_tach']);
});

test('两口并用的供电口只读显示配对，不能在该页修改并联设置', async t => {
  const page = boot(t, 'android');
  const config = defaultConfig();
  config.outputs = [
    { id: 'fan_a', mode: 'four_wire', frequencyHz: 25000, minStartPercent: 25, ppr: 2 },
    { id: 'fan_b', mode: 'four_wire', frequencyHz: 25000, minStartPercent: 25, ppr: 2 },
    { id: 'pump', mode: 'independent_pwm', frequencyHz: 25000, minStartPercent: 30, ppr: 2 }
  ];
  config.groups = [
    { id: 'fan_b_group', outputs: ['fan_b'], tachOutput: 'fan_b', curve: [[25, 0], [35, 25], [60, 100]] },
    { id: 'fan_a_group', outputs: ['fan_a', 'pump'], tachOutput: 'fan_a', curve: [[25, 0], [35, 25], [60, 100]] }
  ];
  await openConnection(page, wifiOff, device, config, {
    fan_a: '["four_wire",25000,25,2,1500,null]',
    pump: '["independent_pwm",25000,30,2,1450,{"kind":"parallel","control":"pwm_tach","pair":["fan_a","pump"],"signal":"fan_a"}]'
  });
  page.tabs.show('control');
  page.openPort('pump');
  const grid = page.get('outputs-editor').children[0].children[0];
  const fields = grid.children;
  assert.equal(fields[0].children[0].value, 'special');
  assert.equal(fields[0].children[0].disabled, true);
  assert.equal(fields[2].children[0].disabled, true);
  assert.equal(fields[3].children[0].disabled, true);
  assert.equal(fields[4].children[0].disabled, true);
  assert.match(page.get('outputs-editor').children[0].children[1].textContent, /由 风扇 A 的设置控制/);
  // 供电口没有测速信号，检测按钮禁用；满速转速仍是本机记录值。
  assert.equal(fields[8].children[1].children[1].disabled, true);
  assert.equal(String(fields[8].children[0].value), '1450');
});

test('满速转速手填后随本机指纹保存，恢复后用于设备页占空比换算', async t => {
  const page = boot(t, 'android');
  await openConnection(page, wifiOff);
  const rpmRecord = '["four_wire",25000,25,2,1500,null]';
  page.tabs.show('control');
  page.openPort('fan_a');
  const grid = page.get('outputs-editor').children[0].children[0];
  const rpmInput = grid.children[8].children[0];
  assert.equal(rpmInput.value, '');
  rpmInput.value = '1500';
  rpmInput.dispatch('input');
  const saving = page.get('save-config-button-bottom').click();
  const write = page.take('saveConfig');
  page.reply(write.id, true, {});
  await page.advance(0);
  const setup = page.take('saveOutputSetup');
  assert.equal(setup.payload.outputs.fan_a, rpmRecord);
  page.reply(setup.id, true, {});
  page.reply(page.next('readConfig'), true, write.payload.config);
  await saving;
  // 设备页：没有实测转速时按占空比换算显示预计转速。
  page.emit('status', {
    schemaVersion: 1, temperatureC: 40, faults: [],
    outputs: { fan_a: { dutyPercent: 50, rpm: null }, fan_b: { dutyPercent: 0, rpm: null }, pump: { dutyPercent: 0, rpm: null } },
    wifi: wifiOff, ota: { state: 'idle' }, temporaryFan: { state: 'idle' }
  });
  assert.equal(page.get('fan-a-rpm').textContent, '≈750');
  assert.equal(page.get('fan-a-duty').textContent, '50% · 占空比换算');
  // 重新读取配置与记录后，转速输入应恢复。
  page.get('read-config-button').click();
  await page.advance(0);
  page.reply(page.next('readConfig'), true, write.payload.config);
  await page.advance(0);
  page.reply(page.next('loadOutputSetup', { deviceId: device.id }), true, { outputs: { fan_a: rpmRecord } });
  await page.advance(0);
  page.tabs.back();
  page.openPort('fan_a');
  assert.equal(String(page.get('outputs-editor').children[0].children[0].children[8].children[0].value), '1500');
});

test('检测转速：风扇 A 走固件自检并把最高转速填入、记录到本机', async t => {
  const page = boot(t, 'android');
  await openConnection(page, wifiOff);
  page.tabs.show('control');
  page.openPort('fan_a');
  const grid = page.get('outputs-editor').children[0].children[0];
  const rpmWrapper = grid.children[8];
  const rpmInput = rpmWrapper.children[0];
  const detect = rpmWrapper.children[1].children[1];
  assert.equal(detect.disabled, false);
  detect.click();
  await page.advance(0);
  page.reply(page.next('setTemporaryFan', { mode: 'self_test', output: 'fan_a' }), true, {});
  await page.advance(0);
  page.emit('status', {
    schemaVersion: 1, faults: [], temperatureC: 40,
    outputs: { fan_a: { dutyPercent: 100, rpm: 1400 }, fan_b: { dutyPercent: 0, rpm: null }, pump: { dutyPercent: 0, rpm: null } },
    wifi: wifiOff, ota: { state: 'idle' },
    temporaryFan: { state: 'running', mode: 'self_test', output: 'fan_a', remainingSeconds: 8, maxRpm: null }
  });
  page.reply(page.next('readStatus'), true, {});
  await page.advance(0);
  await page.advance(500);
  page.emit('status', {
    schemaVersion: 1, faults: [], temperatureC: 40,
    outputs: { fan_a: { dutyPercent: 100, rpm: 1450 }, fan_b: { dutyPercent: 0, rpm: null }, pump: { dutyPercent: 0, rpm: null } },
    wifi: wifiOff, ota: { state: 'idle' },
    temporaryFan: { state: 'completed', mode: 'self_test', output: 'fan_a', remainingSeconds: 0, maxRpm: 1450 }
  });
  page.reply(page.next('readStatus'), true, {});
  await page.advance(0);
  const setup = page.take('saveOutputSetup');
  assert.match(setup.payload.outputs.fan_a, /1450/);
  page.reply(setup.id, true, {});
  await page.advance(0);
  assert.equal(rpmInput.value, '1450');
  assert.match(page.get('toast').textContent, /1450 RPM/);
});

test('检测转速：水泵临时写 100% 曲线读取最高转速后恢复原曲线', async t => {
  const page = boot(t, 'android');
  await openConnection(page, wifiOff);
  page.tabs.show('control');
  page.openPort('pump');
  const grid = page.get('outputs-editor').children[0].children[0];
  const rpmWrapper = grid.children[8];
  const detect = rpmWrapper.children[1].children[1];
  detect.click();
  await page.advance(0);
  const forced = page.take('saveConfig');
  const forcedGroup = forced.payload.config.groups.find(group => group.outputs.includes('pump'));
  assert.deepEqual(forcedGroup.curve, [[0, 100], [90, 100]]);
  page.reply(forced.id, true, {});
  await page.advance(0);
  // 检测轮询 readStatus；后台每 1.5 秒还有一次状态轮询，同样会排队 readStatus，这里一并应答。
  const replyStatus = status => {
    page.emit('status', status);
    while (page.requests.length && page.requests[0].action === 'readStatus') {
      page.reply(page.take('readStatus').id, true, {});
    }
  };
  const pumpStatus = rpm => ({
    schemaVersion: 1, faults: [], temperatureC: 40,
    outputs: { fan_a: { dutyPercent: 0, rpm: null }, fan_b: { dutyPercent: 0, rpm: null }, pump: { dutyPercent: 100, rpm } },
    wifi: wifiOff, ota: { state: 'idle' }, temporaryFan: { state: 'idle' }
  });
  for (let i = 0; i < 10; i += 1) {
    replyStatus(pumpStatus(900 + i * 50));
    await page.advance(0);
    await page.advance(400);
    while (page.requests.length && page.requests[0].action === 'readStatus') {
      page.emit('status', pumpStatus(900 + i * 50));
      page.reply(page.take('readStatus').id, true, {});
    }
  }
  while (page.requests.length && page.requests[0].action === 'readStatus') {
    page.emit('status', pumpStatus(1350));
    page.reply(page.take('readStatus').id, true, {});
  }
  const restore = page.take('saveConfig');
  assert.notDeepEqual(restore.payload.config.groups.find(group => group.outputs.includes('pump')).curve, [[0, 100], [90, 100]]);
  page.reply(restore.id, true, {});
  await page.advance(0);
  while (page.requests.length && page.requests[0].action === 'readStatus') {
    page.reply(page.take('readStatus').id, true, {});
  }
  page.reply(page.next('readConfig'), true, defaultConfig());
  await page.advance(0);
  const setup = page.take('saveOutputSetup');
  assert.match(setup.payload.outputs.pump, /1[0-9]{3}/);
  page.reply(setup.id, true, {});
  await page.advance(0);
  assert.equal(grid.children[8].children[0].value, '1350');
});

test('设备热点搬到固件升级页：「固件」组件替代本地固件和单独上传按钮', () => {
  assert.doesNotMatch(html, /firmware-upload/);
  assert.doesNotMatch(html, /本地固件/);
  assert.match(html, /id="detail-ota"[\s\S]*id="wifi-panel"[\s\S]*id="hotspot-wifi"[\s\S]*id="online-firmware"[\s\S]*id="local-firmware-title">固件</);
  const settingsIndex = html.indexOf('id="view-settings"');
  const detailIndex = html.indexOf('id="detail-ota"');
  const wifiIndex = html.indexOf('id="wifi-panel"');
  assert.ok(settingsIndex >= 0 && settingsIndex < detailIndex && detailIndex < wifiIndex);
  assert.match(html, /id="ota-button"[^>]*>上传固件</);
});

test('设备热点 Wi-Fi：显示设备 SSID，一键连接后能反映断开事件', async t => {
  const page = boot(t, 'android');
  await openConnection(page, wifiOn);
  page.openDetail('ota');
  await page.advance(0);
  // 进入固件升级页会查询当前 Wi-Fi 状态，并刷新一次更新快照。
  page.reply(page.next('hotspotWifiState', { ipv4: '192.168.4.1' }), true, { connected: false });
  await page.advance(0);
  const connect = page.get('hotspot-wifi-connect');
  assert.equal(page.get('hotspot-wifi').hidden, false);
  assert.equal(page.get('hotspot-wifi-ssid').textContent, 'Thermo-Test');
  assert.equal(page.get('hotspot-wifi-state').textContent, '未连接');
  assert.equal(connect.hidden, false);
  assert.equal(connect.disabled, false);
  connect.click();
  await page.advance(0);
  page.reply(page.next('connectHotspot', {
    ssid: 'Thermo-Test', password: '01234567', ipv4: '192.168.4.1'
  }), true, { ssid: 'Thermo-Test' });
  await page.advance(0);
  assert.equal(page.get('hotspot-wifi-state').textContent, '已连接');
  assert.equal(page.get('toast').textContent, '已连接设备热点');
  assert.match(page.get('ota-hint').textContent, /已连接设备热点/);
  // 设备热点丢失后回到未连接并给出可重试提示。
  page.emit('hotspotWifi', { state: 'lost', message: '设备热点连接已断开，可在「设备热点」中重新连接。' });
  assert.equal(page.get('hotspot-wifi-state').textContent, '未连接');
  assert.match(page.get('hotspot-wifi-message').textContent, /已断开/);
  assert.equal(page.get('hotspot-wifi-actions').hidden, false);
});

test('在线固件下载后出现在「固件」组件里，点上传走已下载固件动作', async t => {
  const page = boot(t, 'android', true);
  const snapshot = downloaded => ({
    configured: true, apkVersion: '1.1.13', apkCode: 14, htmlVersion: '1.1.13', htmlRevision: 16,
    apk: null, html: null,
    firmware: { version: '1.1.9', revision: 0, size: 1038944, compatible: true, downloaded }
  });
  page.reply(page.next('updatePageReady', { pageId: 'test-page' }), true, snapshot(false));
  await page.advance(0);
  await openConnection(page, wifiOn);
  page.emit('status', {
    schemaVersion: 1, firmwareVersion: '1.1.9', wifi: wifiOn, ota: { state: 'idle' }, faults: []
  });
  await page.advance(0);
  // 固件版本首次到达会触发一次在线检查。
  page.reply(page.next('checkUpdates', { pageId: 'test-page', firmwareVersion: '1.1.9' }), true, snapshot(false));
  await page.advance(0);
  page.openDetail('ota');
  await page.advance(0);
  page.reply(page.next('hotspotWifiState', { ipv4: '192.168.4.1' }), true, { connected: false });
  await page.advance(0);
  // 进入固件升级页还会刷新一次更新状态。
  while (page.requests.length && page.requests[0].action === 'getUpdateState') {
    page.reply(page.take('getUpdateState').id, true, snapshot(false));
    await page.advance(0);
  }
  page.get('firmware-download').click();
  await page.advance(0);
  page.reply(page.next('downloadUpdate', {
    pageId: 'test-page', kind: 'firmware', revision: 0, version: '1.1.9', firmwareVersion: '1.1.9'
  }), true, snapshot(true));
  await page.advance(0);
  // 下载完成后自动填入「固件」组件，并显示已下载提示。
  assert.match(page.get('firmware-name').textContent, /1\.1\.9/);
  assert.match(page.get('firmware-size').textContent, /KiB/);
  assert.equal(page.get('ota-button').disabled, false);
  assert.match(page.get('firmware-update-message').textContent, /下方「固件」/);
  // 点「上传固件」使用已下载固件动作。
  page.get('ota-button').click();
  await page.advance(0);
  page.reply(page.next('authorizeOTA'), true, {});
  await page.advance(0);
  page.emit('status', {
    schemaVersion: 1, firmwareVersion: '1.1.9', wifi: wifiOn, ota: { state: 'authorized', uploadToken: 'tok' }, faults: []
  });
  page.reply(page.next('readStatus', {}), true, {});
  await page.advance(0);
  page.reply(page.next('uploadDownloadedFirmware', {
    pageId: 'test-page', ipv4: '192.168.4.1', token: 'tok', version: '1.1.9', revision: 0
  }), true, { message: '设备已接收在线固件并将重启。' });
  await page.advance(0);
  // 上传完成后清空选择，避免误以为还能重复上传同一个镜像。
  assert.equal(page.get('firmware-name').textContent, '选择固件文件');
});

test('App 重启后已下载固件自动回到「固件」组件，可强制重新下载', async t => {
  const page = boot(t, 'android', true);
  const snapshot = downloaded => ({
    configured: true, apkVersion: '1.1.14', apkCode: 15, htmlVersion: '1.1.14', htmlRevision: 17,
    apk: null, html: null,
    firmware: { version: '1.1.9', revision: 0, size: 1038944, compatible: true, downloaded }
  });
  page.reply(page.next('updatePageReady', { pageId: 'test-page' }), true, snapshot(true));
  await page.advance(0);
  await openConnection(page, wifiOff);
  // 设备状态到达后，已下载记录应自动填回「固件」组件，而不是只显示“已下载”却无处上传。
  page.emit('status', {
    schemaVersion: 1, firmwareVersion: '1.1.9', wifi: wifiOff, ota: { state: 'idle' },
    reboot: { enabled: false, mode: null, weekday: 0, hour: 3, minute: 0, nextInSeconds: null }
  });
  await page.advance(0);
  if (page.requests.some(request => request.action === 'checkUpdates')) {
    page.reply(page.take('checkUpdates').id, true, snapshot(true));
    await page.advance(0);
  }
  assert.match(page.get('firmware-name').textContent, /1\.1\.9/);
  assert.match(page.get('firmware-size').textContent, /KiB/);
  const redownload = page.get('firmware-redownload');
  assert.equal(redownload.hidden, false);
  assert.equal(redownload.disabled, false);
  // 重新下载带 force，绕过原生“已缓存”短路。
  page.get('firmware-redownload').click();
  await page.advance(0);
  const downloadRequest = page.take('downloadUpdate');
  assert.equal(downloadRequest.payload.force, true);
  page.reply(downloadRequest.id, true, snapshot(true));
  await page.advance(0);
  assert.match(page.get('firmware-name').textContent, /1\.1\.9/);
});

test('设备重启：定时重启按手机时间算延迟，立即重启需要二次确认', async t => {
  const page = boot(t, 'android');
  await openConnection(page, wifiOff);
  page.emit('status', {
    schemaVersion: 1, wifi: wifiOff, ota: { state: 'idle' },
    reboot: { enabled: false, mode: null, weekday: 0, hour: 3, minute: 0, nextInSeconds: null }
  });
  await page.advance(0);
  // 固件支持 reboot 字段后，设置控件可用。
  assert.equal(page.get('reboot-enabled').disabled, false);
  assert.equal(page.get('reboot-state').textContent, '已连接');
  page.get('reboot-enabled').checked = true;
  page.get('reboot-enabled').dispatch('change', { currentTarget: page.get('reboot-enabled') });
  page.get('reboot-mode').value = 'weekly';
  page.get('reboot-mode').dispatch('change', { currentTarget: page.get('reboot-mode') });
  assert.equal(page.get('reboot-weekday-field').hidden, false);
  page.get('reboot-weekday').value = '2';
  page.get('reboot-weekday').dispatch('input', { currentTarget: page.get('reboot-weekday') });
  page.get('reboot-time').value = '04:30';
  page.get('reboot-time').dispatch('input', { currentTarget: page.get('reboot-time') });
  const saving = page.get('reboot-save').click();
  await page.advance(0);
  const schedule = page.take('setRebootSchedule');
  assert.equal(schedule.payload.enabled, true);
  assert.equal(schedule.payload.mode, 'weekly');
  assert.equal(schedule.payload.weekday, 2);
  assert.equal(schedule.payload.hour, 4);
  assert.equal(schedule.payload.minute, 30);
  assert.ok(schedule.payload.delaySeconds > 0 && schedule.payload.delaySeconds <= 604800);
  page.reply(schedule.id, true, {});
  await saving;
  assert.equal(page.get('toast').textContent, '定时重启已保存');
  // 立即重启：第一次点击只进入确认态，第二次才下发指令。
  const rebootButton = page.get('reboot-now');
  rebootButton.click();
  assert.equal(rebootButton.textContent, '再次点击确认重启');
  assert.match(page.get('reboot-message').textContent, /再次点击/);
  rebootButton.click();
  await page.advance(0);
  const rebootRequest = page.take('rebootDevice');
  page.reply(rebootRequest.id, true, { message: '设备正在重启' });
  await page.advance(0);
  assert.match(page.get('reboot-message').textContent, /设备正在重启/);
  page.emit('disconnected', {});
  await page.advance(0);
  assert.equal(page.get('reboot-state').textContent, '未连接设备');
});

test('运行统计与曲线页结构：记录在前、实时卡/旧面板已删除、曲线页有标签与导入弹窗', () => {
  assert.doesNotMatch(html, /thermal-temperature-value|thermal-fan-a-rpm|thermal-pump-rpm/);
  assert.match(html, /id="thermal-capability"[\s\S]*id="thermal-records-panel"[\s\S]*id="thermal-fans-title"/);
  assert.doesNotMatch(html, /thermal-import-file|thermal-scheme-select|thermal-scheme-apply|data-open-view/);
  assert.match(html, /id="curve-scheme-chips"[\s\S]*id="curve-import-open"[^>]*>导入/);
  assert.match(html, /id="curve-import-dialog"[\s\S]*id="curve-import-copy"/);
  assert.match(html, /id="curve-scheme-add"/);
});
