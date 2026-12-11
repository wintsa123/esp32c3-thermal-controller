'use strict';

const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const { test } = require('node:test');
const { runInNewContext } = require('node:vm');
const {
  parseImport, makePreview, matchesConfig, readHistory, buildExport, scopedRequest, confirmCurves, canUseFan, createUi
} = require('../mobile/web/thermal-tools.js');

const valid = '{"schemaVersion":1,"groups":[{"id":"fan_group","curve":[[0,0],[32.12,45.67],[90,100]]}]}';
const outputs = ['fan_a', 'fan_b', 'pump'];
const savedConfig = () => ({
  schemaVersion: 1,
  deviceName: 'device-name-secret', deviceId: 'device-id-secret', password: 'ap-secret', uploadToken: 'ota-secret',
  ntcSupplyMv: 3299, overTempC: 87.5,
  outputs: [{ id: 'fan_a', mode: 'three_wire' }, { id: 'fan_b', mode: 'four_wire' }, { id: 'pump', mode: 'four_wire' }],
  groups: [{ id: 'fan_group', outputs: ['fan_a', 'fan_b'], tachOutput: 'fan_b', curve: [[25, 30], [60, 100]], token: 'group-secret' },
    { id: 'pump_group', outputs: ['pump'], tachOutput: null, curve: [[25, 30], [60, 100]] }]
});
const history = (output, generation = 7) => ({
  schemaVersion: 1, output, generation, token: 'history-secret',
  bins: [{ lowerC: 85, upperC: 90, samples: 10, averageDutyPercent: 70, rpmSamples: 2, averageRpm: 1780, deviceName: 'bin-secret' },
    { lowerC: 30, upperC: 35, samples: 1, averageDutyPercent: 30, rpmSamples: 0, averageRpm: null }]
});

function changeCurve(config, groups) {
  return { ...config, groups: config.groups.map(group => {
    const replacement = groups.find(item => item.id === group.id);
    return replacement ? { ...group, curve: replacement.curve.map(point => point.map(Math.fround)) } : group;
  }) };
}

test('strict import rejects unrelated or duplicate keys and malformed curve nodes', () => {
  assert.deepEqual(parseImport(`\uFEFF${valid}`), [{ id: 'fan_group', curve: [[0, 0], [Math.fround(32.12), Math.fround(45.67)], [90, 100]] }]);
  assert.deepEqual(parseImport(valid.replace('fan_group', 'foo\\"{bar}')), [{ id: 'foo"{bar}', curve: parseImport(valid)[0].curve }]);
  for (const text of [
    valid.replace('"schemaVersion":1', '"schemaVersion":1,"overTempC":85'),
    valid.replace('"schemaVersion":1', '"schemaVersion":1,"schemaVersio\\u006e":1'),
    valid.replace('"schemaVersion":1', '"schemaVersion":"1"'),
    valid.replace('"curve":', '"curve":[],"curve":'),
    valid.replace('"curve":', '"outputs":["fan_a"],"curve":'),
    valid.replace('"curve":', '"mode":"four_wire","curve":'),
    valid.replace('"curve":', '"__proto__":{},"curve":'),
    valid.replace('[0,0],[32.12,45.67],[90,100]', '[0,0]]'),
    valid.replace('[0,0],[32.12,45.67],[90,100]', '[90,0],[89,100]'),
    valid.replace('32.12', '1e-100'), // 转成 f32 后与零重合。
    valid.replace('45.67', '1e999'),
    valid.replace('45.67', '-0.01'),
    valid.replace('45.67', '100.001'),
    valid.replace('45.67', '"45.67"'),
    valid.replace('90,100', '90.01,100'),
    valid.replace('90,100', '90,100,1'),
    valid.replace('[0,0],[32.12,45.67],[90,100]', '[25,100]'),
    valid.replace('[0,0],[32.12,45.67],[90,100]', Array.from({ length: 17 }, (_, i) => `[${i},100]`).join(',')),
    valid.replace('fan_group', '\u6e29'.repeat(6000)),
    valid.replace(/\[(\{.*\})\]/, '[$1,$1]')
  ]) assert.throws(() => parseImport(text), { name: 'Error' }, text.slice(0, 250));
});

test('preview binds only requested curves and refuses unknown groups or changed scheme members', () => {
  const desired = parseImport(valid);
  assert.throws(() => makePreview(savedConfig(), [{ ...desired[0], id: 'foreign_group' }]), /foreign_group/);
  assert.throws(() => makePreview(savedConfig(), [{ ...desired[0], outputs: ['fan_a'] }]), /fan_group.*成员/);
  const preview = makePreview(savedConfig(), desired);
  assert.deepEqual(preview.groups, [{ ...desired[0], outputs: ['fan_a', 'fan_b'] }]);
  assert.deepEqual(preview.before[0].curve, [[25, 30], [60, 100]]);
});

test('one replacement write, f32 readback matching and verified members', async () => {
  const before = savedConfig();
  // 固件输出整数或提升到 f64 的精确 f32，不做业务舍入。
  const preview = makePreview(before, parseImport(valid));
  const applied = changeCurve(before, preview.groups);
  let read = 0;
  let invalidated = false;
  const commands = [];
  const request = async (action, payload) => {
    commands.push(action);
    if (action === 'readConfig') return ++read === 1 ? before : applied;
    assert.ok(invalidated);
    assert.deepEqual(payload, { groups: preview.groups });
    return {};
  };
  assert.deepEqual(await confirmCurves(request, preview, () => { invalidated = true; }), applied);
  assert.deepEqual(commands, ['readConfig', 'replaceThermalCurves', 'readConfig']);
  assert.ok(matchesConfig(applied, [{ id: 'fan_group', curve: [[0, 0], [32.12, 45.67], [90, 100]], outputs: ['fan_b', 'fan_a'] }]));
  assert.ok(!matchesConfig(applied, [{ ...preview.groups[0], outputs: ['fan_b'] }]));
  assert.deepEqual(applied.groups[1], before.groups[1]);
  assert.equal(applied.overTempC, before.overTempC);
});

test('preflight conflicts, write failure, readback failure and mismatch cannot report success', async () => {
  const config = savedConfig();
  const preview = makePreview(config, parseImport(valid));
  const conflict = savedConfig();
  conflict.groups[0].curve[0][1] = 35;
  let invalidations = 0;
  const invalidate = () => { invalidations++; };
  await assert.rejects(confirmCurves(async action => {
    assert.equal(action, 'readConfig');
    return conflict;
  }, preview, invalidate), /已变化/);
  assert.equal(invalidations, 1);

  for (const reason of ['write', 'read', 'mismatch']) {
    let reads = 0;
    let writes = 0;
    await assert.rejects(confirmCurves(async action => {
      if (action === 'replaceThermalCurves') {
        writes++;
        if (reason === 'write') throw new Error('GATT write rejected');
        return {};
      }
      if (++reads === 2 && reason === 'read') throw new Error('timeout');
      return config;
    }, preview, invalidate), reason === 'write' ? /写入未获确认/ : /未能确认曲线已保存/);
    assert.equal(writes, 1);
    assert.equal(reads, reason === 'write' ? 1 : 2);
  }
  assert.equal(invalidations, 4);
});

test('disconnect or reconnect during preflight precludes a write, even with the same device id', async () => {
  const connection = { id: 'same-id' };
  let now = connection;
  let resume;
  const commands = [];
  const scoped = scopedRequest(action => {
    commands.push(action);
    return new Promise(resolve => { resume = resolve; });
  }, () => now === connection);
  const preview = makePreview(savedConfig(), parseImport(valid));
  const result = assert.rejects(confirmCurves(scoped, preview, assert.fail), /设备连接已变化/);
  now = { id: 'same-id' };
  resume(savedConfig());
  await result;
  assert.deepEqual(commands, ['readConfig']);
});

test('history export preserves no-tach null, excludes all private and unrelated fields, and rejects mixed generations', () => {
  const snapshots = outputs.map(id => history(id));
  const result = buildExport(savedConfig(), snapshots);
  assert.equal(result.configuration.overTempC, 87.5);
  assert.equal(result.configuration.groups[0].tachOutput, 'fan_b');
  assert.deepEqual(result.history.outputs.map(item => item.output), outputs);
  assert.equal(result.history.generation, 7);
  assert.equal(result.history.outputs[0].bins[0].averageRpm, null);
  assert.equal(result.history.outputs[0].bins[0].rpmSamples, 0);
  assert.equal(result.history.outputs[0].bins[1].upperC, 90);
  assert.ok(!/secret|ntcSupplyMv|password|deviceName|deviceId|uploadToken/.test(JSON.stringify(result)));
  assert.doesNotThrow(() => parseImport(JSON.stringify(result.aiInstructions.returnFormat)));
  assert.throws(() => buildExport(savedConfig(), [history('fan_a'), history('fan_b', 8), history('pump')]), /代次变化/);
  assert.throws(() => readHistory(history('fan_a'), 'pump'), /统计格式无效/);
  const malformed = history('fan_a');
  malformed.bins[1].averageRpm = 0;
  assert.throws(() => readHistory(malformed, 'fan_a'), /无效的温区样本/);
});

test('fan eligibility distinguishes FG from independent PWM and shared power modes', () => {
  for (const [mode, selfTest, fullSpeed] of [
    ['three_wire', true, false], ['four_wire', true, true], ['two_wire', false, false], ['independent_pwm', false, true]
  ]) {
    assert.equal(canUseFan(mode, 'self_test'), selfTest);
    assert.equal(canUseFan(mode, 'full_speed'), fullSpeed);
  }
});

// 最小 DOM 驱动实际界面处理器。仅模拟原生 BLE 和 Android 文件选择，
// 解析、命令顺序、显示及每设备状态均运行真实 Web 代码。
const html = readFileSync(join(__dirname, '../mobile/web/index.html'), 'utf8');
class Element {
  constructor(tag) {
    this.tag = tag; this.events = {}; this.children = []; this.value = ''; this.disabled = false; this.dataset = {};
    this.classList = { add() {}, remove() {}, toggle() {} };
  }
  set textContent(value) { this.text = String(value); }
  get textContent() { return this.text || ''; }
  addEventListener(event, handler) { this.events[event] = handler; }
  append(...children) {
    this.children.push(...children);
    if (this.tag === 'select') this.value = (this.children.find(child => child.selected) || this.children[0]).value;
  }
  replaceChildren(...children) { this.children = children; if (this.tag === 'select') this.value = children[0]?.value ?? ''; }
  focus() {}
  setAttribute() {}
  querySelectorAll() { return []; }
  get valueAsNumber() { return Number(this.value); }
  scrollIntoView() {}
  fire(event = 'click') { return !this.disabled && this.events[event]?.({ currentTarget: this }); }
}

const tick = () => new Promise(resolve => setImmediate(resolve));
function htmlElements() {
  const ids = new Map();
  for (const [, tag, attrs, id] of html.matchAll(/<([a-z][\w-]*)([^<>]*? id="([^" ]+)"[^<>]*)>/g)) {
    assert.ok(!ids.has(id), `duplicate HTML id ${id}`);
    ids.set(id, Object.assign(new Element(tag), { hidden: /\bhidden\b/.test(attrs), disabled: /\bdisabled\b/.test(attrs) }));
  }
  return ids;
}

function mount(supported = true, overrides = {}) {
  const ids = htmlElements();
  const $ = id => ids.get(id);
  const entries = [{ hidden: true }, { hidden: true }];
  const document = { getElementById: $, querySelectorAll: () => entries, createElement: tag => new Element(tag) };
  const state = { connected: { id: 'device-a' }, detail: 'thermal', savedConfig: savedConfig(),
    status: { faults: [], temporaryFan: { state: 'idle' } } };
  const requests = [];
  const toasts = [];
  let persistentConfig = savedConfig();
  let stored = [];
  const ui = createUi({ document, state, available: overrides.available ?? true,
    onCapability() {}, refresh: () => ui.render(), hasCurveDraft: () => false,
    isOutputConfigured: overrides.isOutputConfigured || (() => true),
    acceptCurves: config => { state.savedConfig = config; }, showToast: message => toasts.push(message),
    updateConfig: task => task(),
    request: async (action, payload) => {
      requests.push({ action, payload });
      switch (action) {
        case 'getThermalCapabilities': return { supported };
        case 'readConfig': return persistentConfig;
        case 'readThermalHistory': return history(payload.output);
        case 'replaceThermalCurves': persistentConfig = changeCurve(persistentConfig, payload.groups); return {};
        case 'loadThermalSchemes': assert.equal(payload.deviceId, state.connected.id); return { schemes: stored };
        case 'saveThermalSchemes': assert.equal(payload.deviceId, state.connected.id); stored = payload.schemes; return {};
        case 'setTemporaryFan': state.status.temporaryFan = payload.mode === 'stop' ? { state: 'stopped', output: 'fan_a', mode: 'self_test' }
          : { state: 'running', ...payload, remainingSeconds: 9 }; return {};
        case 'readStatus': case 'copyThermalJson': return {};
        case 'saveThermalJson': return { cancelled: true };
        default: throw new Error(action);
      }
    }
  });
  ui?.onConnectionChange();
  return { $, ui, entries, state, requests, toasts, stored: () => stored,
    setConfig: config => { persistentConfig = config; } };
}

test('unsupported shell hides entries; supported shell on old firmware shows an upgrade notice only', async () => {
  const offline = mount(true, { available: false });
  assert.equal(offline.ui, null);
  assert.ok(offline.entries.every(entry => entry.hidden));
  assert.equal(offline.requests.length, 0);
  const legacy = mount(false);
  await tick();
  assert.ok(legacy.entries.every(entry => !entry.hidden));
  assert.match(legacy.$('thermal-capability').textContent, /请升级固件/);
  assert.equal(legacy.$('thermal-tools').hidden, true);
  assert.deepEqual(legacy.requests.map(item => item.action), ['getThermalCapabilities']);
});

test('UI filters history, imports files with an explicit preview, and exports via the Android actions', async () => {
  const { $, requests, state, toasts } = mount();
  await tick();
  assert.equal($('thermal-tools').hidden, false);
  assert.equal($('thermal-history-rows').children[0].children[3].textContent, '无测速');
  $('thermal-history-output').value = 'pump';
  $('thermal-history-output').fire('change');
  await tick();
  assert.deepEqual(requests.at(-1), { action: 'readThermalHistory', payload: { output: 'pump' } });
  const bytes = new TextEncoder().encode(valid);
  $('thermal-import-file').files = [{ size: bytes.length, arrayBuffer: async () => bytes.buffer }];
  await $('thermal-import-file').fire('change');
  await tick();
  assert.equal($('thermal-preview').hidden, false);
  assert.ok(!requests.some(item => item.action === 'replaceThermalCurves'));
  $('thermal-confirm').fire();
  await tick();
  assert.deepEqual(requests.slice(-3).map(item => item.action), ['readConfig', 'replaceThermalCurves', 'readConfig']);
  assert.match(toasts.at(-1), /回读已确认/);
  assert.ok(matchesConfig(state.savedConfig, [{ ...parseImport(valid)[0], outputs: ['fan_a', 'fan_b'] }]));
  $('thermal-copy').fire();
  await tick();
  assert.equal(requests.at(-1).action, 'copyThermalJson');
  assert.equal(JSON.parse(requests.at(-1).payload.text).history.outputs.length, 3);
  const count = toasts.length;
  $('thermal-save-file').fire();
  await tick();
  assert.equal(requests.at(-1).action, 'saveThermalJson');
  assert.equal(toasts.length, count, 'picker cancellation is not a successful save');
});

test('scheme UI persists up to eight sets for the current device and refuses repartitioned groups', async () => {
  const { $, setConfig, stored, requests } = mount();
  await tick();
  for (let i = 0; i < 8; i++) {
    $('thermal-scheme-name').value = `Preset ${i}`;
    $('thermal-scheme-save').fire();
    await tick();
  }
  assert.equal(stored().length, 8);
  assert.equal($('thermal-scheme-save').disabled, true);
  $('thermal-scheme-name').value = 'Renamed';
  $('thermal-scheme-rename').fire();
  await tick();
  assert.equal(stored()[7].name, 'Renamed');
  const repartitioned = savedConfig();
  repartitioned.groups[0].outputs = ['fan_a'];
  repartitioned.groups[1].outputs = ['fan_b', 'pump'];
  setConfig(repartitioned);
  $('thermal-scheme-apply').fire();
  await tick();
  assert.equal($('thermal-preview').hidden, true);
  assert.match($('thermal-error').textContent, /接口成员已变化/);
  assert.ok(!requests.some(item => item.action === 'replaceThermalCurves'));
  $('thermal-scheme-delete').fire();
  assert.equal(stored().length, 8);
  $('thermal-scheme-delete-confirm').fire();
  await tick();
  assert.equal(stored().length, 7);
});

test('temporary UI shows shared power, target countdown, restoration, and null self-test result', async () => {
  const { $, ui, state, requests } = mount();
  await tick();
  assert.match($('thermal-fan-note-fan_a').textContent, /同时上电/);
  assert.equal($('thermal-full-fan_a').disabled, true);
  assert.equal($('thermal-full-fan_b').disabled, false);
  $('thermal-test-fan_a').fire();
  await tick();
  assert.deepEqual(requests.at(-2), { action: 'setTemporaryFan', payload: { mode: 'self_test', output: 'fan_a' } });
  assert.match($('thermal-temporary-status').textContent, /剩余 9 秒/);
  $('thermal-stop').fire();
  await tick();
  assert.deepEqual(requests.at(-2), { action: 'setTemporaryFan', payload: { mode: 'stop' } });
  state.status.temporaryFan = { state: 'completed', mode: 'self_test', output: 'fan_a', maxRpm: null };
  ui.render();
  assert.match($('thermal-temporary-status').textContent, /未读到测速信号，请检查接线和 PPR/);
});

function bootApp(thermalApiVersion) {
  const ids = htmlElements();
  const $ = id => ids.get(id);
  const requests = [];
  const ipcs = [];
  const noop = () => {};
  const entries = [{ hidden: true }, { hidden: true }];
  const dataset = (element, values) => Object.assign(element.dataset, values);
  const port = new Element('button');
  dataset(port, { portTarget: 'fan_a' });
  const link = new Element('button');
  dataset(link, { openDetail: 'thermal' });
  link.closest = () => $('view-device');
  $('view-device').id = 'view-device';
  const details = { device: ['thermal'], control: ['outputs'], settings: [] };
  for (const [view, pages] of Object.entries(details)) {
    $(`view-${view}`).querySelectorAll = selector => selector === '[data-detail]' ? pages.map(page => {
      const element = $(`detail-${page}`);
      dataset(element, { detail: page });
      return element;
    }) : [new Element('div')];
  }
  const document = {
    getElementById: $, createElement: tag => new Element(tag), body: new Element('body'), documentElement: new Element('html'),
    querySelectorAll: selector => ({ '[data-port-target]': [port], '[data-open-detail]': [link], '[data-thermal-entry]': entries })[selector] || [],
    querySelector(selector) {
      const [, view, name] = /^#view-([\w-]+) \[data-detail="([\w-]+)"\]$/.exec(selector) || [];
      return details[view]?.includes(name) ? $(`detail-${name}`) : null;
    }
  };
  const window = { location: { search: '' }, scrollTo: noop, thermoCurveEditor: { create: () => new Element('div') } };
  const invoke = (action, payload, id) => { requests.push({ action, payload }); ipcs.push({ action, id }); };
  if (thermalApiVersion !== null) window.AndroidBridge = { thermalApiVersion: () => thermalApiVersion,
    invoke: (action, json, id) => invoke(action, JSON.parse(json), id) };
  else window.webkit = { messageHandlers: { thermo: { postMessage: ({ action, payload, id }) => invoke(action, payload, id) } } };
  const globals = { window, document, TextEncoder, TextDecoder, getComputedStyle: () => ({ getPropertyValue: () => '26px' }),
    setTimeout: noop, clearTimeout: noop, setInterval: noop, clearInterval: noop };
  const scripts = ['thermal-tools.js', 'app.js'];
  for (const script of scripts) runInNewContext(readFileSync(join(__dirname, '../mobile/web', script), 'utf8'), globals);
  const response = (action, value) => {
    const index = ipcs.findIndex(item => item.action === action);
    assert.notEqual(index, -1, `request ${action} not issued`);
    const [{ id }] = ipcs.splice(index, 1);
    window.thermoNativeResult(id, true, value);
  };
  return { $, entries, port, link, requests, response, event: window.thermoNativeEvent };
}

function realisticConfig(threeWire) {
  const config = savedConfig();
  config.outputs = outputs.map((id, index) => ({ id, mode: threeWire && !index ? 'three_wire' : 'four_wire',
    frequencyHz: 25000, ppr: 2, minStartPercent: index === 2 ? 30 : 25 }));
  return config;
}

test('existing three-wire mode remains selectable and survives a normal settings write on iOS', async () => {
  const { $, entries, port, requests, event, response } = bootApp(null);
  assert.ok(entries.every(item => item.hidden));
  event('connected', { id: 'ios-device' });
  response('readConfig', realisticConfig(true));
  await tick();
  response('loadOutputSetup', { outputs: {} });
  await tick();
  port.fire();
  const [card] = $('outputs-editor').children;
  const [grid, note] = card.children;
  const select = grid.children[0].children[0];
  assert.equal(select.value, 'three_wire');
  // 新语义：两线/三线由固件对 EN 供电线斩波调速（旧文案「不调制电源」已废弃）。
  assert.match(note.textContent, /EN 供电线斩波调速/);
  assert.match(note.textContent, /必须归入同一个组/);
  assert.equal(note.hidden, false);
  const [, frequency, start, ppr] = grid.children;
  // 三种接线模式下频率与最小启动占空比都必须可见（旧行为是选到三线时隐藏）。
  assert.ok(!frequency.hidden);
  assert.ok(!start.hidden);
  assert.ok(!ppr.hidden);
  select.value = 'four_wire';
  select.fire('change');
  // 字段在任何模式下都不再被隐藏（hidden 从未赋值即保持可见）。
  assert.ok(!frequency.hidden);
  assert.ok(!start.hidden);
  assert.equal(frequency.children[0].value, 25000);
  assert.equal(start.children[0].value, 25);
  select.value = 'three_wire';
  select.fire('change');
  // 从四线切回两线/三线：频率仍是四线默认值 25000，自动改为斩波默认 250 并提示。
  assert.equal(frequency.children[0].value, 250);
  assert.match($('toast').textContent, /250 Hz/);
  ppr.children[0].value = 3;
  ppr.children[0].fire('input');
  $('save-config-button-bottom').fire();
  assert.equal(requests.at(-1).action, 'saveConfig');
  assert.deepEqual(JSON.parse(JSON.stringify(requests.at(-1).payload.config.outputs[0])),
    { id: 'fan_a', mode: 'three_wire', frequencyHz: 250, minStartPercent: 25, ppr: 3 });
});

test('Android v1 checks port setup records before allowing an otherwise eligible factory-default fan', async () => {
  const { $, entries, link, event, response, requests } = bootApp(1);
  assert.ok(entries.every(item => !item.hidden));
  event('connected', { id: 'android-device' });
  response('getThermalCapabilities', { supported: true });
  response('readConfig', realisticConfig(false));
  await tick();
  response('loadOutputSetup', { outputs: { fan_b: JSON.stringify(['four_wire', 25000, 25, 2]) } });
  await tick();
  event('status', { schemaVersion: 1, temperatureC: 40, outputs: { fan_a: { rpm: null, dutyPercent: 40 } },
    faults: [], ota: { state: 'idle' }, temporaryFan: { state: 'idle' } });
  link.fire();
  assert.equal($('thermal-temperature-value').textContent, '40.0');
  assert.equal($('thermal-fan-a-rpm').textContent, '无测速');
  assert.match($('thermal-fan-note-fan_a').textContent, /先在调速页确认/);
  assert.equal($('thermal-test-fan_a').disabled, true);
  assert.equal($('thermal-full-fan_a').disabled, true);
  assert.equal($('thermal-test-fan_b').disabled, false);
  assert.equal($('thermal-full-fan_b').disabled, false);
  $('thermal-test-fan_a').fire();
  assert.ok(!requests.some(item => item.action === 'setTemporaryFan'));
  event('status', { schemaVersion: 1, faults: [], ota: { state: 'authorized' }, temporaryFan: { state: 'idle' } });
  assert.equal($('thermal-test-fan_b').disabled, true);
});
