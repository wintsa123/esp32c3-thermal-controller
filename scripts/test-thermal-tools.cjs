'use strict';

const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const { test } = require('node:test');
const { runInNewContext } = require('node:vm');
const {
  parseImport, makePreview, matchesConfig, readHistory, buildExport, scopedRequest, confirmCurves, canUseFan, createUi,
  readRecordList, readRecord, formatClock, timeAxis, temperatureAxis, rpmAxis
} = require('../mobile/web/thermal-tools.js');
const { workingTemperature, create: createCurveEditor } = require('../mobile/web/curve-editor.js');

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

// 设备记录：列表 JSON（固件契约）+ 32 字节头 + 5 字节/采样的二进制（时间戳由索引推出）。
const RECORD_PERIOD_MS = 3000;
const recordList = () => ({
  schemaVersion: 1, samplePeriodMs: RECORD_PERIOD_MS, capacitySamples: 1632,
  records: [
    { id: 3, startUptimeSec: 300, periodMs: RECORD_PERIOD_MS, samples: 3, bytes: 32 + 3 * 5, complete: true },
    { id: 9, startUptimeSec: 1234, periodMs: RECORD_PERIOD_MS, samples: 6, bytes: 32 + 6 * 5, complete: false },
    { id: 5, startUptimeSec: 500, periodMs: RECORD_PERIOD_MS, samples: 4, bytes: 32 + 4 * 5, complete: true }
  ]
});
// [温度 i8（null = 0x80 无效）, 风扇 A, 风扇 B]；第 i 点时间 = i × 3000 ms。
const RECORD_ROWS = [
  [26, 0, null],
  [40, 1200, 1100],
  [null, null, null],
  [55, 1500, null],
  [60, 1600, 1500],
  [58, null, 1400]
];
function recordFile(rows = RECORD_ROWS, { startUptimeSec = 1234, periodMs = RECORD_PERIOD_MS } = {}) {
  const buffer = Buffer.alloc(32 + rows.length * 5);
  buffer.write('TRC1', 0, 'ascii');
  buffer[4] = 1;
  buffer.writeUInt32LE(startUptimeSec, 8);
  buffer.writeUInt32LE(periodMs, 12);
  buffer.writeUInt32LE(rows.length, 16);
  buffer.writeUInt32LE(0, 20);
  rows.forEach(([temperature, rpmA, rpmB], index) => {
    const offset = 32 + index * 5;
    buffer.writeInt8(temperature === null ? -128 : temperature, offset);
    buffer.writeUInt16LE(rpmA === null ? 0xffff : rpmA, offset + 1);
    buffer.writeUInt16LE(rpmB === null ? 0xffff : rpmB, offset + 3);
  });
  return buffer;
}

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

test('record list normalization sorts newest first and rejects malformed entries', () => {
  const list = readRecordList(recordList());
  assert.deepEqual(list.records.map(record => record.id), [9, 5, 3]);
  assert.equal(list.capacitySamples, 1632);
  assert.deepEqual(list.records[0], { id: 9, startUptimeSec: 1234, periodMs: 3000, samples: 6, bytes: 62, complete: false });
  const broken = [
    { ...recordList(), schemaVersion: 2 },
    { ...recordList(), samplePeriodMs: 0 },
    { ...recordList(), capacitySamples: 999999 },
    { ...recordList(), records: 'nope' },
    { ...recordList(), records: [null] },
    { ...recordList(), records: [{ id: 2, startUptimeSec: 1, periodMs: 3000, samples: 2, bytes: 42 }] },
    { ...recordList(), records: [{ id: 2, startUptimeSec: 1, periodMs: 3000, samples: 2, bytes: 43, complete: true }] },
    { ...recordList(), records: [{ id: 2, startUptimeSec: 1, periodMs: 3000, samples: 3, bytes: 46, complete: true }] },
    { ...recordList(), records: [recordList().records[0], recordList().records[0]] }
  ];
  for (const value of broken) assert.throws(() => readRecordList(value), { name: 'Error' });
  assert.equal(readRecordList({ ...recordList(), records: [] }).records.length, 0);
});

test('record blob parsing maps invalid sentinels to null and rejects truncation or wrong header', () => {
  const file = recordFile();
  const parsed = readRecord(file.toString('base64'));
  assert.equal(parsed.startUptimeSec, 1234);
  assert.equal(parsed.periodMs, 3000);
  assert.equal(parsed.sampleCount, 6);
  // 时间戳隐式：第 i 点 = i × periodMs / 1000 秒。
  assert.deepEqual(parsed.samples.map(sample => sample.second), [0, 3, 6, 9, 12, 15]);
  assert.deepEqual(parsed.samples.map(sample => sample.temperatureC), [26, 40, null, 55, 60, 58]);
  assert.deepEqual(parsed.samples.map(sample => sample.rpmA), [0, 1200, null, 1500, 1600, null]);
  assert.deepEqual(parsed.samples.map(sample => sample.rpmB), [null, 1100, null, null, 1500, 1400]);
  assert.throws(() => readRecord(file.subarray(0, file.length - 1).toString('base64')), /长度不符/);
  const badMagic = Buffer.from(file);
  badMagic.write('XRC1', 0, 'ascii');
  assert.throws(() => readRecord(badMagic.toString('base64')), /文件标识/);
  const badVersion = Buffer.from(file);
  badVersion[4] = 2;
  assert.throws(() => readRecord(badVersion.toString('base64')), /版本/);
  assert.throws(() => readRecord('not-base64!'), /Base64/);
  assert.throws(() => readRecord(''), /Base64/);
  // 5 字节/点的长度校验：多截一段（8 字节时代的尾部残留）必须被拒绝。
  assert.throws(() => readRecord(recordFile(RECORD_ROWS, { periodMs: 3000 }).subarray(0, 32).toString('base64')), /长度不符/);
});

test('record chart axes stay inside 0–90 °C and mm:ss, and scale RPM to a round maximum', () => {
  assert.equal(formatClock(1234), '20:34');
  assert.equal(formatClock(0), '00:00');
  assert.equal(formatClock(7200), '120:00');
  assert.deepEqual(temperatureAxis([25, 60]), { axisMin: 20, axisMax: 70, ticks: [20, 30, 40, 50, 60, 70] });
  assert.deepEqual(temperatureAxis([0]), { axisMin: 0, axisMax: 10, ticks: [0, 5, 10] });
  assert.equal(temperatureAxis([90]).axisMax, 90);
  assert.deepEqual(rpmAxis([1780]), { axisMin: 0, axisMax: 2000, ticks: [0, 500, 1000, 1500, 2000] });
  assert.deepEqual(rpmAxis([0]), { axisMin: 0, axisMax: 1000, ticks: [0, 250, 500, 750, 1000] });
  assert.deepEqual(timeAxis(10), { axisMax: 10, ticks: [0, 2, 4, 6, 8, 10] });
  assert.deepEqual(timeAxis(5110), { axisMax: 5400, ticks: [0, 1800, 3600, 5400] });
});

test('working temperature follows the lowest curve node and is null without a valid curve', () => {
  assert.equal(workingTemperature([[35, 0], [60, 100]]), 35);
  // 草稿节点顺序不保证递增时取最小温度节点（配置要求严格递增，第一个节点即最小节点）。
  assert.equal(workingTemperature([[60, 100], [32.12, 10], [90, 100]]), 32.12);
  assert.equal(workingTemperature([[35, 0]]), 35);
  assert.equal(workingTemperature([]), null);
  assert.equal(workingTemperature([[null, 0], [undefined, 50]]), null);
  assert.equal(workingTemperature(null), null);
});

test('curve editor renders the working temperature and updates it live', () => {
  // curve-editor.create() 直接使用全局 document；这里临时注入最小 DOM 驱动真实组件。
  const previous = global.document;
  global.document = { createElement: tag => new Element(tag), createElementNS: (namespace, tag) => new Element(tag), activeElement: null };
  try {
    const editor = createCurveEditor({ id: 'fan_group', curve: [[35, 0], [60, 100]] }, { minTemp: 0, maxTemp: 90 });
    const working = editor.children[1];
    assert.equal(working.className, 'thermo-curve__working');
    assert.equal(working.textContent, '工作温度 35 °C 起转（曲线起点）；低于 35 °C 输出 0% 停转');
    const [selectField, tempField] = editor.children[5].children;
    assert.ok(selectField && tempField);
    // 把起点温度改到 45 °C：组件重排后工作温度应实时跟随。
    const tempInput = tempField.children[1];
    tempInput.value = '45';
    tempInput.fire('change');
    assert.equal(working.textContent, '工作温度 45 °C 起转（曲线起点）；低于 45 °C 输出 0% 停转');
    // 越界输入被拒绝，工作温度保持上一次有效曲线的值。
    tempInput.value = '999';
    tempInput.fire('change');
    assert.equal(working.textContent, '工作温度 45 °C 起转（曲线起点）；低于 45 °C 输出 0% 停转');
    assert.match(editor.children[6].textContent, /0 至 90/);
  } finally {
    if (previous === undefined) delete global.document;
    else global.document = previous;
  }
});

test('曲线编辑器在记录满速转速时显示右侧 RPM 轴和节点预计转速', () => {
  const previous = global.document;
  global.document = { createElement: tag => new Element(tag), createElementNS: (namespace, tag) => new Element(tag), activeElement: null };
  try {
    const editor = createCurveEditor({ id: 'fan_group', curve: [[25, 50], [60, 100]] }, { minTemp: 0, maxTemp: 90, rpmMax: 1500 });
    const svg = editor.children[2];
    const texts = svg.children.filter(node => node.tag === 'text');
    const rpmTicks = texts.filter(node => (node.attributes.class || '').includes('rpm-tick'));
    assert.equal(rpmTicks.length, 5);
    assert.deepEqual(rpmTicks.map(node => node.textContent), ['0', '375', '750', '1125', '1500']);
    assert.ok(texts.some(node => node.textContent === '转速 (RPM)'));
    // 节点下拉与提示里显示按满速转速换算的预计转速。
    const select = editor.children[5].children[0].children[1];
    assert.match(select.children[0].textContent, /≈750 RPM/);
    assert.match(editor.children[3].textContent, /满速 1500 RPM/);
  } finally {
    if (previous === undefined) delete global.document;
    else global.document = previous;
  }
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
    this.tag = tag; this.events = {}; this.children = []; this.value = ''; this.disabled = false; this.dataset = {}; this.attributes = {}; this.open = false;
    this.classList = { add() {}, remove() {}, toggle() {} };
  }
  set textContent(value) { this.text = String(value); }
  get textContent() { return this.text || ''; }
  addEventListener(event, handler) { this.events[event] = handler; }
  dispatch(type, event) { return this.events[type]?.(event); }
  append(...children) {
    this.children.push(...children);
    if (this.tag === 'select') this.value = (this.children.find(child => child.selected) || this.children[0]).value;
  }
  replaceChildren(...children) { this.children = children; if (this.tag === 'select') this.value = children[0]?.value ?? ''; }
  focus() {}
  showModal() { this.open = true; }
  close() { this.open = false; this.events.close?.({ target: this }); }
  setAttribute(name, value) { this.attributes[name] = String(value); }
  dispatchEvent() { return true; }
  querySelectorAll() { return []; }
  get valueAsNumber() { return Number(this.value); }
  scrollIntoView() {}
  fire(event = 'click') { return !this.disabled && this.events[event]?.({ currentTarget: this, target: this }); }
  keydown(key) { return this.events.keydown?.({ key, preventDefault() {} }); }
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
  const document = {
    getElementById: $, querySelectorAll: () => entries, createElement: tag => new Element(tag),
    createElementNS: (namespace, tag) => new Element(tag)
  };
  const state = { connected: { id: 'device-a' }, detail: overrides.detail || 'thermal', savedConfig: savedConfig(),
    status: { faults: [], temporaryFan: { state: 'idle' } } };
  const requests = [];
  const toasts = [];
  const copied = [];
  const filled = [];
  const file = recordFile();
  let persistentConfig = savedConfig();
  let stored = overrides.schemes ? overrides.schemes.map(scheme => ({ ...scheme })) : [];
  let recordFailures = overrides.recordError ? 1 : 0;
  const ui = createUi({ document, state, available: overrides.available ?? true,
    recordsAvailable: overrides.recordsAvailable ?? true,
    wifiEndpoint: overrides.wifiEndpoint === undefined ? () => '192.168.4.1' : overrides.wifiEndpoint,
    copyText: async text => { copied.push(text); },
    fillCurveDraft: groups => { filled.push(groups); },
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
        case 'fetchRecords': return overrides.noRecords
          ? { schemaVersion: 1, samplePeriodMs: RECORD_PERIOD_MS, capacitySamples: 1632, records: [] } : recordList();
        case 'fetchRecord':
          if (recordFailures > 0) { recordFailures--; throw new Error('该记录已被新记录覆盖。'); }
          assert.equal(payload.id, 9);
          return { byteLength: file.length, base64: file.toString('base64') };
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
  return { $, ui, entries, state, requests, toasts, copied, filled, stored: () => stored,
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

function chartParts(host, tag, className) {
  const svg = host.children[0];
  assert.equal(svg?.tag, 'svg', 'chart host should contain one svg');
  return svg.children.filter(node => node.tag === tag && (!className || (node.attributes.class || '').includes(className)));
}

test('record UI lists newest records, opens one into two hand-drawn charts, and returns to the list', async () => {
  const { $, requests } = mount();
  await tick();
  assert.equal($('thermal-tools').hidden, false);
  assert.equal($('thermal-records-panel').hidden, false);
  assert.equal($('thermal-records-hint').hidden, true);
  $('thermal-records-refresh').fire();
  await tick();
  assert.deepEqual(requests.at(-1), { action: 'fetchRecords', payload: { ipv4: '192.168.4.1' } });
  const rows = $('thermal-records-list').children;
  assert.equal(rows.length, 3);
  assert.equal(rows[0].children[0].children[0].textContent, '记录 #9');
  assert.equal(rows[0].children[1].textContent, '00:15');
  assert.match(rows[0].children[0].children[1].textContent, /每 3 秒一点/);
  assert.equal($('thermal-records-list').hidden, false);
  rows[0].fire();
  await tick();
  assert.deepEqual(requests.at(-1), { action: 'fetchRecord', payload: { ipv4: '192.168.4.1', id: 9 } });
  assert.equal($('thermal-record-detail-view').hidden, false);
  assert.equal($('thermal-record-detail-error').hidden, true, $('thermal-record-detail-error').textContent);
  assert.equal($('thermal-record-charts').hidden, false);
  assert.match($('thermal-record-detail-meta').textContent, /开始 20:34/);
  assert.match($('thermal-record-detail-meta').textContent, /时长 00:15/);
  assert.match($('thermal-record-detail-meta').textContent, /每 3 秒一点/);
  assert.match($('thermal-record-detail-meta').textContent, /未完成/);
  // 温度在第 3 个点（6 s）无效 → 折线断成两段，而不是把无效点连成直线。
  assert.equal(chartParts($('thermal-record-temp-chart'), 'path', 'record-line-temp').length, 2);
  // 风扇 A 在 6 s、15 s 处无效；风扇 B 前段只有 3 s 一个孤立有效点，画成圆点。
  assert.equal(chartParts($('thermal-record-rpm-chart'), 'path', 'record-line-fan-a').length, 2);
  assert.equal(chartParts($('thermal-record-rpm-chart'), 'path', 'record-line-fan-b').length, 1);
  assert.equal(chartParts($('thermal-record-rpm-chart'), 'circle', 'record-point-fan-b').length, 1);
  assert.equal(chartParts($('thermal-record-temp-chart'), 'line', 'record-crosshair').length, 1);
  assert.match($('thermal-record-temp-readout').textContent, /点按或滑动/);
  $('thermal-record-back').fire();
  assert.equal($('thermal-record-detail-view').hidden, true);
  assert.equal($('thermal-records-list').children.length, 3);
});

test('record download failure shows a readable error and retry succeeds', async () => {
  const { $ } = mount(true, { recordError: true });
  await tick();
  $('thermal-records-refresh').fire();
  await tick();
  $('thermal-records-list').children[0].fire();
  await tick();
  assert.equal($('thermal-record-detail-view').hidden, false);
  assert.match($('thermal-record-detail-error').textContent, /该记录已被新记录覆盖/);
  assert.equal($('thermal-record-retry').hidden, false);
  assert.equal($('thermal-record-charts').hidden, true);
  $('thermal-record-retry').fire();
  await tick();
  assert.equal($('thermal-record-retry').hidden, true);
  assert.equal($('thermal-record-detail-error').hidden, true);
  assert.equal($('thermal-record-charts').hidden, false);
});

test('record panel guides hotspot setup, shows an empty list, and hides for old shells', async () => {
  const offline = mount(true, { wifiEndpoint: () => null });
  await tick();
  assert.match(offline.$('thermal-records-hint').textContent, /开启设备热点/);
  assert.equal(offline.$('thermal-records-refresh').disabled, true);
  offline.$('thermal-records-refresh').fire();
  await tick();
  assert.ok(!offline.requests.some(item => item.action === 'fetchRecords'));

  const empty = mount(true, { noRecords: true });
  await tick();
  empty.$('thermal-records-refresh').fire();
  await tick();
  assert.match(empty.$('thermal-records-status').textContent, /还没有运行记录/);
  assert.equal(empty.$('thermal-records-list').hidden, true);

  const legacy = mount(true, { recordsAvailable: false });
  await tick();
  assert.equal(legacy.$('thermal-records-panel').hidden, true);
});

const storedScheme = (name = '夏季静音') => ({
  name,
  groups: savedConfig().groups.map(group => ({ id: group.id, outputs: [...group.outputs], curve: group.curve.map(point => [...point]) }))
});

test('curve toolbar chips create, highlight, preview-switch and delete local schemes', async () => {
  const { $, setConfig, stored, requests, state } = mount(true, { detail: 'curves', schemes: [storedScheme()] });
  await tick();
  // 已保存方案渲染成 chip；与设备曲线一致时高亮为当前生效。
  assert.equal($('curve-scheme-chips').children.length, 1);
  assert.match($('curve-scheme-chips').children[0].className, /is-active/);
  assert.match($('curve-scheme-status').textContent, /1 \/ 8/);
  const chipMain = $('curve-scheme-chips').children[0].children[0];
  assert.equal(chipMain.textContent, '夏季静音');
  chipMain.fire();
  await tick();
  // 点击 chip = 原“预览切换”：读配置 → 显示新旧曲线对比，确认后才写入。
  assert.equal($('thermal-preview').hidden, false);
  assert.ok(!requests.some(item => item.action === 'replaceThermalCurves'));
  $('thermal-confirm').fire();
  await tick();
  assert.deepEqual(requests.slice(-3).map(item => item.action), ['readConfig', 'replaceThermalCurves', 'readConfig']);
  assert.ok(matchesConfig(state.savedConfig, storedScheme().groups));

  // ＋ 新建：输入名称后把设备当前曲线保存为第二套方案。
  $('curve-scheme-add').fire();
  assert.equal($('curve-scheme-create').hidden, false);
  $('curve-scheme-name').value = '夜间';
  $('curve-scheme-create-confirm').fire();
  await tick();
  assert.equal(stored().length, 2);
  assert.equal(stored()[1].name, '夜间');
  assert.equal($('curve-scheme-create').hidden, true);
  assert.equal($('curve-scheme-chips').children.length, 2);

  // 删除 chip：直接删除本机方案，不改设备。
  $('curve-scheme-chips').children[1].children[1].fire();
  await tick();
  assert.equal(stored().length, 1);
  assert.equal($('curve-scheme-chips').children.length, 1);

  // 分组成员已变化时拒绝套用，错误显示在曲线页。
  const repartitioned = savedConfig();
  repartitioned.groups[0].outputs = ['fan_a'];
  repartitioned.groups[1].outputs = ['fan_b', 'pump'];
  setConfig(repartitioned);
  $('curve-scheme-chips').children[0].children[0].fire();
  await tick();
  assert.equal($('thermal-preview').hidden, true);
  assert.match($('curve-error').textContent, /接口成员已变化/);
});

test('import dialog validates JSON, fills the curve editor draft, and copies the AI format', async () => {
  const { $, copied, filled, toasts } = mount(true, { detail: 'curves' });
  await tick();
  $('curve-import-open').fire();
  assert.equal($('curve-import-dialog').open, true);
  $('curve-import-text').value = valid;
  $('curve-import-confirm').fire();
  assert.equal(filled.length, 1);
  assert.deepEqual(filled[0], parseImport(valid));
  assert.equal($('curve-import-dialog').open, false);
  assert.match(toasts.at(-1), /已导入 1 个分组的曲线/);

  // 非法 JSON：弹窗保持打开并在弹窗内显示错误。
  $('curve-import-open').fire();
  $('curve-import-text').value = '{"schemaVersion":1,"groups":[]}';
  $('curve-import-confirm').fire();
  assert.equal(filled.length, 1);
  assert.equal($('curve-import-dialog').open, true);
  assert.match($('curve-import-error').textContent, /1–3 个分组/);
  $('curve-import-cancel').fire();
  assert.equal($('curve-import-dialog').open, false);

  // “复制格式给 AI”包含分组结构、curve 与取值范围说明，并给出已复制反馈。
  $('curve-import-open').fire();
  $('curve-import-copy').fire();
  await tick();
  assert.equal(copied.length, 1);
  assert.match(copied[0], /"outputs"/);
  assert.match(copied[0], /"tachOutput"/);
  assert.match(copied[0], /"curve"/);
  assert.match(copied[0], /0–90 °C/);
  assert.equal($('curve-import-copy').textContent, '已复制');
});

test('export panel still copies thermal JSON via the Android actions', async () => {
  const { $, requests, toasts } = mount();
  await tick();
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
  // 三线时整组用斩波默认频率 250 Hz（风扇 A/B 共用 FAN_EN，必须同组同频）。
  config.outputs = outputs.map((id, index) => ({ id, mode: threeWire && !index ? 'three_wire' : 'four_wire',
    frequencyHz: threeWire ? 250 : 25000, ppr: 2, minStartPercent: index === 2 ? 30 : 25 }));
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
  // 顺序：负载接线、第三条线功能、特殊接线方式、负载控制方式、并联接口、PWM 频率、最小启动占空比、测速 PPR、满速转速。
  const [lineField, thirdField, , , , frequency, start, ppr] = grid.children;
  const lineSelect = lineField.children[0];
  const thirdSelect = thirdField.children[0];
  assert.equal(lineSelect.value, 'three');
  assert.equal(thirdField.hidden, false);
  assert.equal(thirdSelect.value, 'tach');
  // 新语义：两线/三线由固件对 EN 供电线斩波调速（旧文案「不调制电源」已废弃）。
  assert.match(note.textContent, /EN 供电斩波/);
  assert.match(note.textContent, /必须归入同一个组/);
  assert.equal(note.hidden, false);
  // 三种接线模式下频率与最小启动占空比都必须可见（旧行为是选到三线时隐藏）。
  assert.ok(!frequency.hidden);
  assert.ok(!start.hidden);
  assert.ok(!ppr.hidden);
  lineSelect.value = 'four';
  lineSelect.fire('change');
  // 切到四线：第三条线选择收起，频率保持四线默认值。
  assert.equal(thirdField.hidden, true);
  assert.equal(frequency.children[0].value, 25000);
  assert.equal(start.children[0].value, 25);
  lineSelect.value = 'three';
  lineSelect.fire('change');
  // 从四线切回三线·测速：频率仍是四线默认值 25000，自动改为斩波默认 250 并提示。
  assert.equal(thirdField.hidden, false);
  assert.equal(thirdSelect.value, 'tach');
  assert.equal(frequency.children[0].value, 250);
  assert.match($('toast').textContent, /250 Hz/);
  // 三线内部把第三根线改成 PWM：线数不变，模式换成第 4 脚 PWM，频率回到 25 kHz。
  thirdSelect.value = 'pwm';
  thirdSelect.fire('change');
  assert.equal(lineSelect.value, 'three');
  assert.equal(frequency.children[0].value, 25000);
  thirdSelect.value = 'tach';
  thirdSelect.fire('change');
  assert.equal(frequency.children[0].value, 250);
  ppr.children[0].value = 3;
  ppr.children[0].fire('input');
  $('save-config-button-bottom').fire();
  assert.equal(requests.at(-1).action, 'saveConfig');
  assert.deepEqual(JSON.parse(JSON.stringify(requests.at(-1).payload.config.outputs[0])),
    { id: 'fan_a', mode: 'three_wire', frequencyHz: 250, minStartPercent: 25, ppr: 3 });
});

test('三线 PWM 映射到 independent_pwm，且频率回到第 4 脚默认值', async () => {
  const { $, port, requests, event, response } = bootApp(1);
  event('connected', { id: 'android-device' });
  response('getThermalCapabilities', { supported: true });
  response('readConfig', realisticConfig(false));
  await tick();
  response('loadOutputSetup', { outputs: {} });
  await tick();
  port.fire();
  const [fanGrid] = $('outputs-editor').children[0].children;
  const [lineField, thirdField] = fanGrid.children;
  const lineSelect = lineField.children[0];
  const thirdSelect = thirdField.children[0];
  lineSelect.value = 'three';
  lineSelect.fire('change');
  assert.deepEqual(thirdSelect.children.map(option => option.value), ['tach', 'pwm']);
  assert.equal(thirdField.hidden, false);
  thirdSelect.value = 'pwm';
  thirdSelect.fire('change');
  assert.equal(fanGrid.children[5].children[0].value, 25000);
  $('save-config-button-bottom').fire();
  await tick();
  assert.equal(requests.at(-1).action, 'saveConfig');
  assert.equal(requests.at(-1).payload.config.outputs[0].mode, 'independent_pwm');
  assert.equal(requests.at(-1).payload.config.outputs[0].frequencyHz, 25000);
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
  // 运行统计页不再有实时读数卡；风扇自检状态与入口仍保留。
  assert.equal($('thermal-tools').hidden, false);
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
