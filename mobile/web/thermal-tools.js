(() => {
  'use strict';

  const OUTPUTS = Object.freeze(['fan_a', 'fan_b', 'pump']);
  const LABELS = Object.freeze({ fan_a: '风扇 A', fan_b: '风扇 B', pump: '水泵' });
  const MAX_IMPORT_BYTES = 16 * 1024;
  const MAX_SCHEMES = 8;
  const inRange = (value, min, max) => Number.isFinite(value) && value >= min && value <= max;
  const u32 = value => Number.isInteger(value) && inRange(value, 0, 0xffffffff);
  const exactKeys = (value, keys) => !!value && typeof value === 'object' && !Array.isArray(value) &&
    Object.keys(value).length === keys.length && keys.every(key => Object.prototype.hasOwnProperty.call(value, key));

  // 先用 JSON.parse 校验语法，再检查原文中会被 JSON.parse 静默覆盖的同名键（含转义键）。
  function parseImport(text) {
    if (typeof text !== 'string' || text.length > MAX_IMPORT_BYTES || new TextEncoder().encode(text).length > MAX_IMPORT_BYTES) {
      throw new Error('曲线 JSON 不能超过 16 KiB。');
    }
    text = text.replace(/^\uFEFF/, '');
    let value;
    try { value = JSON.parse(text); }
    catch (_) { throw new Error('曲线 JSON 格式无效。'); }
    const objects = [];
    for (const [token] of text.matchAll(/"(?:\\[\s\S]|[^"\\])*"\s*:|"(?:\\[\s\S]|[^"\\])*"|[{}]/g)) {
      if (token === '{') objects.push(new Set());
      else if (token === '}') objects.pop();
      else if (token.endsWith(':')) {
        const key = JSON.parse(token.slice(0, -1));
        const keys = objects[objects.length - 1];
        if (keys.has(key)) throw new Error('曲线 JSON 含重复字段。');
        keys.add(key);
      }
    }
    if (!exactKeys(value, ['schemaVersion', 'groups']) || value.schemaVersion !== 1) {
      throw new Error('仅接受 schemaVersion: 1 与 groups，不能包含接线、保护阈值等配置。');
    }
    return validateGroups(value.groups, false);
  }

  function normalizeCurve(curve, id) {
    if (!Array.isArray(curve) || !inRange(curve.length, 2, 16)) throw new Error(`分组 ${id} 的曲线须有 2–16 个节点。`);
    let previous = -1;
    return curve.map(point => {
      if (!Array.isArray(point) || point.length !== 2 || !inRange(point[0], 0, 90) || !inRange(point[1], 0, 100)) {
        throw new Error(`分组 ${id} 的节点须为 [0–90°C, 0–100%] 的有效数值。`);
      }
      // 固件按 f32 存储；禁止舍入后重合的温度，也用同一种精度核对读回结果。
      const [temperature, duty] = point.map(Math.fround);
      if (temperature <= previous) throw new Error(`分组 ${id} 的节点温度必须严格递增，且固件精度下不能重合。`);
      previous = temperature;
      return [temperature, duty];
    });
  }

  function validateGroups(groups, withOutputs, exact = true) {
    if (!Array.isArray(groups) || !inRange(groups.length, 1, OUTPUTS.length)) throw new Error('须指定 1–3 个分组。');
    const ids = new Set();
    const members = new Set();
    const keys = withOutputs ? ['id', 'outputs', 'curve'] : ['id', 'curve'];
    return groups.map(group => {
      if ((exact && !exactKeys(group, keys)) || !group || typeof group.id !== 'string' || !group.id) {
        throw new Error('分组字段无效；回传分组仅允许 id 与 curve。');
      }
      const { id } = group;
      if (ids.has(id)) throw new Error(`分组 ${id} 重复。`);
      ids.add(id);
      const curve = normalizeCurve(group.curve, id);
      if (!withOutputs) return { id, curve };
      if (!Array.isArray(group.outputs) || !inRange(group.outputs.length, 1, OUTPUTS.length)) {
        throw new Error(`分组 ${id} 的成员无效。`);
      }
      for (const output of group.outputs) {
        if (!OUTPUTS.includes(output) || members.has(output)) throw new Error(`分组 ${id} 的成员无效或重复。`);
        members.add(output);
      }
      return { id, outputs: [...group.outputs], curve };
    });
  }

  function configGroups(config) {
    if (config?.schemaVersion !== 1 || !Array.isArray(config.outputs) || !inRange(config.overTempC, 0, 90)) {
      throw new Error('设备回读的配置格式或版本无效。');
    }
    return validateGroups(config.groups, true, false);
  }

  function sameMembers(left, right) {
    return left.length === right.length && left.every(output => right.includes(output));
  }

  function sameCurve(left, right) {
    return left.length === right.length && left.every(([temperature, duty], index) =>
      Math.fround(temperature) === Math.fround(right[index][0]) && Math.fround(duty) === Math.fround(right[index][1]));
  }

  function makePreview(config, proposed) {
    const current = configGroups(config);
    const before = proposed.map(group => {
      const saved = current.find(candidate => candidate.id === group.id);
      if (!saved) throw new Error(`设备没有分组 ${group.id}，无法套用。`);
      if (group.outputs && !sameMembers(group.outputs, saved.outputs)) {
        throw new Error(`分组 ${group.id} 的接口成员已变化，不能套用此方案。`);
      }
      return saved;
    });
    const groups = proposed.map(({ id, curve }, index) => ({ id, outputs: [...before[index].outputs], curve }));
    return { before, groups };
  }

  function matchesConfig(config, expected) {
    const actual = configGroups(config);
    return expected.every(group => actual.some(candidate => candidate.id === group.id &&
      sameMembers(candidate.outputs, group.outputs) && sameCurve(candidate.curve, group.curve)));
  }

  function readHistory(value, output) {
    if (value?.schemaVersion !== 1 || value.output !== output || !OUTPUTS.includes(output) || !u32(value.generation) ||
        !Array.isArray(value.bins) || value.bins.length > 18) throw new Error('设备返回的温区统计格式无效。');
    const seen = new Set();
    const bins = value.bins.map(row => {
      if (!row) throw new Error('设备返回了无效的温区样本。');
      const { lowerC, upperC, samples, averageDutyPercent, rpmSamples, averageRpm } = row;
      if (!inRange(lowerC, 0, 85) || lowerC % 5 !== 0 || upperC !== lowerC + 5 || seen.has(lowerC) ||
          !u32(samples) || !u32(rpmSamples) || rpmSamples > samples ||
          (samples ? !inRange(averageDutyPercent, 0, 100) : averageDutyPercent !== null && averageDutyPercent !== 0) ||
          (rpmSamples ? !inRange(averageRpm, 0, 0xffffffff) : averageRpm !== null)) {
        throw new Error('设备返回了无效的温区样本。');
      }
      seen.add(lowerC);
      return { lowerC, upperC, samples, averageDutyPercent: samples ? averageDutyPercent : null, rpmSamples, averageRpm };
    }).sort((left, right) => left.lowerC - right.lowerC);
    return { schemaVersion: 1, generation: value.generation, output, bins };
  }

  // ---- 设备运行记录：列表 JSON + 二进制记录文件 ----
  // 设备在热点后提供 GET /api/v1/records 与 /api/v1/records/<id>；页面来自 file://，
  // 跨域 fetch 会被 WebView 拒绝，因此两个请求都经 Android 原生动作代理（见 MainActivity.fetchRecords/fetchRecord）。
  // 固件契约（最终形态）：头部 32 字节，随后每点 5 字节——temp i8（整数 °C，-128 = 无效）、
  // rpmA u16、rpmB u16（0xFFFF = 无效）；时间戳隐式，第 i 点时间 = i × periodMs / 1000 秒。
  const MAX_RECORD_SAMPLES = 1632;
  const RECORD_HEADER_BYTES = 32;
  const RECORD_SAMPLE_BYTES = 5;
  const RECORD_MAX_BYTES = RECORD_HEADER_BYTES + MAX_RECORD_SAMPLES * RECORD_SAMPLE_BYTES; // 8192
  const INVALID_TEMPERATURE = -128;
  const INVALID_RPM = 0xffff;
  const BASE64_ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  // 解码上限跟随原生读取上限（8192 字节 + 余量），避免把超出设备的负载交给解析器。
  const RECORD_MAX_BASE64_CHARS = Math.ceil((RECORD_MAX_BYTES + 1024) / 3) * 4;
  const TIME_STEPS = Object.freeze([1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 21600, 43200]);
  const RPM_STEPS = Object.freeze([250, 500, 1000, 1500, 2000, 2500, 3000, 4000, 5000, 10000, 20000, 25000, 50000]);

  // 设备没有 RTC：所有时间都是相对记录起点的秒数，统一显示为 mm:ss（分钟位可超过 99）。
  function formatClock(value) {
    const total = Number.isFinite(value) ? Math.max(0, Math.floor(value)) : 0;
    return `${String(Math.floor(total / 60)).padStart(2, '0')}:${String(total % 60).padStart(2, '0')}`;
  }

  function formatCount(value) {
    return String(Math.max(0, Math.floor(Number(value) || 0))).replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  }

  function formatPeriod(periodMs) {
    if (!Number.isFinite(periodMs) || periodMs <= 0) return '—';
    return periodMs % 1000 === 0 ? `${periodMs / 1000} 秒` : `${periodMs} 毫秒`;
  }

  const base64Error = () => new Error('设备返回的记录数据不是有效的 Base64。');

  function decodeBase64(text) {
    if (typeof text !== 'string' || !text || text.length > RECORD_MAX_BASE64_CHARS || text.length % 4 !== 0 ||
        !/^[A-Za-z0-9+/]*={0,2}$/.test(text)) throw base64Error();
    const padding = text.endsWith('==') ? 2 : text.endsWith('=') ? 1 : 0;
    const bytes = new Uint8Array((text.length / 4) * 3 - padding);
    let buffer = 0;
    let bits = 0;
    let offset = 0;
    for (let index = 0; index < text.length; index++) {
      const char = text[index];
      if (char === '=') continue;
      const value = BASE64_ALPHABET.indexOf(char);
      if (value < 0) throw base64Error();
      buffer = (buffer << 6) | value;
      bits += 6;
      if (bits >= 8) {
        bits -= 8;
        bytes[offset++] = (buffer >> bits) & 0xff;
      }
    }
    if (offset !== bytes.length) throw base64Error();
    return bytes;
  }

  // 列表契约见 protocol：schemaVersion 1、每项 {id, startUptimeSec, periodMs, samples, bytes, complete}。
  // bytes 必须正好是 32 字节头 + samples × 8 字节，避免把截断的文件当成完整记录。
  function readRecordList(value) {
    if (value?.schemaVersion !== 1) throw new Error('设备返回的记录列表格式或版本无效。');
    if (!Number.isInteger(value.samplePeriodMs) || !inRange(value.samplePeriodMs, 1, 3_600_000) ||
        !Number.isInteger(value.capacitySamples) || !inRange(value.capacitySamples, 0, MAX_RECORD_SAMPLES) ||
        !Array.isArray(value.records)) {
      throw new Error('设备返回的记录列表格式或版本无效。');
    }
    const seen = new Set();
    const records = value.records.map(entry => {
      if (!entry || typeof entry !== 'object' || Array.isArray(entry)) throw new Error('设备返回了无效的记录条目。');
      const { id, startUptimeSec, periodMs, samples, bytes, complete } = entry;
      if (!u32(id) || !u32(startUptimeSec) || !Number.isInteger(periodMs) || !inRange(periodMs, 1, 3_600_000) ||
          !Number.isInteger(samples) || !inRange(samples, 0, value.capacitySamples) ||
          !Number.isInteger(bytes) || bytes !== RECORD_HEADER_BYTES + samples * RECORD_SAMPLE_BYTES ||
          typeof complete !== 'boolean') {
        throw new Error('设备返回了无效的记录条目。');
      }
      if (seen.has(id)) throw new Error('设备返回了重复的记录编号。');
      seen.add(id);
      return { id, startUptimeSec, periodMs, samples, bytes, complete };
    });
    // 设备没有 RTC，startUptimeSec 跨重启不可比；记录编号是唯一可靠的“新→旧”依据。
    records.sort((left, right) => right.id - left.id);
    return { samplePeriodMs: value.samplePeriodMs, capacitySamples: value.capacitySamples, records };
  }

  // 32 字节小端头（TRC1/version=1/startUptimeSec/periodMs/sampleCount/crc32），随后每条 5 字节：
  // temp i8 整数 °C（-128 无效）、rpmA u16、rpmB u16（0xFFFF 无效）；采样时间由索引推出。
  function readRecord(base64) {
    const data = decodeBase64(base64);
    if (data.length < RECORD_HEADER_BYTES) throw new Error('设备返回的记录数据不完整。');
    if (String.fromCharCode(data[0], data[1], data[2], data[3]) !== 'TRC1') throw new Error('设备返回的记录文件标识无效。');
    if (data[4] !== 1) throw new Error(`不支持的记录文件版本：${data[4]}。`);
    const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
    const startUptimeSec = view.getUint32(8, true);
    const periodMs = view.getUint32(12, true);
    const sampleCount = view.getUint32(16, true);
    const crc32 = view.getUint32(20, true);
    if (!Number.isInteger(periodMs) || !inRange(periodMs, 1, 3_600_000) || !inRange(sampleCount, 0, MAX_RECORD_SAMPLES)) {
      throw new Error('设备返回的记录头无效。');
    }
    const expected = RECORD_HEADER_BYTES + sampleCount * RECORD_SAMPLE_BYTES;
    if (data.length !== expected) throw new Error(`记录数据长度不符（应为 ${expected} 字节，实际 ${data.length} 字节）。`);
    const samples = new Array(sampleCount);
    for (let index = 0; index < sampleCount; index++) {
      const offset = RECORD_HEADER_BYTES + index * RECORD_SAMPLE_BYTES;
      const rawTemperature = view.getInt8(offset);
      const rawFanA = view.getUint16(offset + 1, true);
      const rawFanB = view.getUint16(offset + 3, true);
      samples[index] = {
        second: index * periodMs / 1000,
        temperatureC: rawTemperature === INVALID_TEMPERATURE ? null : rawTemperature,
        rpmA: rawFanA === INVALID_RPM ? null : rawFanA,
        rpmB: rawFanB === INVALID_RPM ? null : rawFanB
      };
    }
    return { startUptimeSec, periodMs, sampleCount, crc32, samples };
  }

  function axisTicks(axisMin, axisMax, step) {
    const ticks = [];
    for (let value = axisMin; value <= axisMax + 1e-9; value += step) ticks.push(value);
    return ticks;
  }

  // 温度轴固定 0–90 °C 范围内按 5 °C（跨度大时 10 °C）自适应。
  function temperatureAxis(values) {
    let minimum = Infinity;
    let maximum = -Infinity;
    for (const value of values) {
      if (value < minimum) minimum = value;
      if (value > maximum) maximum = value;
    }
    let lower = Math.max(0, Math.floor((minimum - 2) / 5) * 5);
    let upper = Math.min(90, Math.ceil((maximum + 2) / 5) * 5);
    if (upper - lower < 10) {
      upper = Math.min(90, lower + 10);
      if (upper - lower < 10) lower = Math.max(0, upper - 10);
    }
    const step = upper - lower > 40 ? 10 : 5;
    lower = Math.max(0, Math.floor(lower / step) * step);
    upper = Math.min(90, Math.ceil(upper / step) * step);
    if (upper <= lower) upper = Math.min(90, lower + step);
    return { axisMin: lower, axisMax: upper, ticks: axisTicks(lower, upper, step) };
  }

  function rpmAxis(values) {
    let maximum = 0;
    for (const value of values) if (value > maximum) maximum = value;
    const target = maximum > 0 ? maximum : 1000;
    const step = RPM_STEPS.find(candidate => Math.ceil(target / candidate) <= 4) ||
      Math.ceil(target / RPM_STEPS[RPM_STEPS.length - 1]) * RPM_STEPS[RPM_STEPS.length - 1];
    const axisMax = Math.ceil(target / step) * step;
    return { axisMin: 0, axisMax, ticks: axisTicks(0, axisMax, step) };
  }

  function timeAxis(maxSeconds) {
    const target = Math.max(1, maxSeconds);
    const last = TIME_STEPS[TIME_STEPS.length - 1];
    const step = TIME_STEPS.find(candidate => Math.ceil(target / candidate) <= 5) || Math.ceil(target / last) * last;
    const axisMax = Math.ceil(target / step) * step;
    return { axisMax, ticks: axisTicks(0, axisMax, step) };
  }

  function svgNode(document, tag, attributes, text) {
    const element = document.createElementNS('http://www.w3.org/2000/svg', tag);
    for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, String(value));
    if (text !== undefined) element.textContent = text;
    return element;
  }

  function emptyChart(document, host, message) {
    const paragraph = document.createElement('p');
    paragraph.className = 'record-chart-empty';
    paragraph.textContent = message;
    host.replaceChildren(paragraph);
  }

  // 无效值处断开：先把连续有效的点收集成一段，遇 null 收段；孤立单点画成圆点而不是连成直线。
  function appendSeries(document, svg, times, values, lineClass, pointClass, xOf, yOf) {
    let segment = [];
    const flush = () => {
      if (segment.length > 1) {
        const d = segment.map((point, index) => `${index ? 'L' : 'M'}${point.x.toFixed(1)} ${point.y.toFixed(1)}`).join('');
        svg.append(svgNode(document, 'path', { d, class: `record-line ${lineClass}`, 'aria-hidden': 'true' }));
      } else if (segment.length === 1) {
        svg.append(svgNode(document, 'circle', {
          cx: segment[0].x.toFixed(1), cy: segment[0].y.toFixed(1), r: 2.2,
          class: `record-point ${pointClass}`, 'aria-hidden': 'true'
        }));
      }
      segment = [];
    };
    values.forEach((value, index) => {
      if (value === null || value === undefined) { flush(); return; }
      segment.push({ x: xOf(times[index]), y: yOf(value) });
    });
    flush();
  }

  // 手写 SVG 折线图：网格、刻度、折线与点按/滑动读数。宽度按容器实测，回退 340（测试环境没有布局）。
  function renderLineChart(options) {
    const { document, host, readout, times, series, xAxis, yAxis, formatY, describe, ariaLabel, readoutHint } = options;
    const width = Math.max(260, Math.min(720, Math.round(host.clientWidth || 340)));
    const height = 190;
    const padding = { left: 44, right: 12, top: 14, bottom: 30 };
    const plotWidth = width - padding.left - padding.right;
    const plotHeight = height - padding.top - padding.bottom;
    const xOf = seconds => padding.left + Math.min(1, Math.max(0, seconds / xAxis.axisMax)) * plotWidth;
    const yOf = value => padding.top + (1 - Math.min(1, Math.max(0, (value - yAxis.axisMin) / (yAxis.axisMax - yAxis.axisMin)))) * plotHeight;
    const svg = svgNode(document, 'svg', {
      viewBox: `0 0 ${width} ${height}`, role: 'img', 'aria-label': ariaLabel, preserveAspectRatio: 'xMidYMid meet'
    });
    svg.append(svgNode(document, 'title', {}, ariaLabel));
    for (const tick of yAxis.ticks) {
      const y = yOf(tick);
      svg.append(svgNode(document, 'line', {
        x1: padding.left, x2: width - padding.right, y1: y.toFixed(1), y2: y.toFixed(1), class: 'record-grid'
      }));
      svg.append(svgNode(document, 'text', {
        x: padding.left - 7, y: (y + 3).toFixed(1), class: 'record-axis-label', 'text-anchor': 'end'
      }, formatY(tick)));
    }
    for (const tick of xAxis.ticks) {
      const x = xOf(tick);
      svg.append(svgNode(document, 'line', {
        x1: x.toFixed(1), x2: x.toFixed(1), y1: padding.top, y2: padding.top + plotHeight, class: 'record-grid'
      }));
      svg.append(svgNode(document, 'text', {
        x: x.toFixed(1), y: height - 9, class: 'record-axis-label', 'text-anchor': 'middle'
      }, formatClock(tick)));
    }
    for (const entry of series) {
      appendSeries(document, svg, times, entry.values, entry.lineClass, entry.pointClass, xOf, yOf);
    }
    if (readout) {
      const crosshair = svgNode(document, 'line', {
        x1: padding.left, x2: padding.left, y1: padding.top, y2: padding.top + plotHeight,
        class: 'record-crosshair', visibility: 'hidden', 'aria-hidden': 'true'
      });
      svg.append(crosshair);
      const hint = readoutHint || '点按或滑动图表查看数值。';
      const update = event => {
        if (typeof svg.getBoundingClientRect !== 'function' || !times.length) return;
        const rect = svg.getBoundingClientRect();
        if (!rect.width) return;
        const localX = (event.clientX - rect.left) * (width / rect.width);
        const seconds = ((localX - padding.left) / plotWidth) * xAxis.axisMax;
        let best = 0;
        for (let index = 1; index < times.length; index++) {
          if (Math.abs(times[index] - seconds) < Math.abs(times[best] - seconds)) best = index;
        }
        crosshair.setAttribute('x1', xOf(times[best]).toFixed(1));
        crosshair.setAttribute('x2', xOf(times[best]).toFixed(1));
        crosshair.setAttribute('visibility', 'visible');
        readout.textContent = describe(best);
      };
      const hide = () => {
        crosshair.setAttribute('visibility', 'hidden');
        readout.textContent = hint;
      };
      readout.hidden = false;
      readout.textContent = hint;
      svg.addEventListener('pointermove', update);
      svg.addEventListener('pointerdown', update);
      svg.addEventListener('pointerleave', hide);
      svg.addEventListener('pointercancel', hide);
    }
    host.replaceChildren(svg);
  }

  function buildExport(config, snapshots) {
    const groups = configGroups(config).map((group, index) => ({
      ...group,
      tachOutput: group.outputs.includes(config.groups[index].tachOutput) ? config.groups[index].tachOutput : null
    }));
    const outputs = OUTPUTS.map(id => readHistory(snapshots.find(value => value?.output === id), id));
    if (outputs.some(value => value.generation !== outputs[0].generation)) {
      throw new Error('读取期间统计代次变化，请重新导出。');
    }
    // 只构建明确定义的字段。切勿透传配置、状态、BLE 设备对象或原始历史行。
    return {
      schemaVersion: 1,
      configuration: { overTempC: config.overTempC, groups },
      history: {
        generation: outputs[0].generation, binWidthC: 5, sampleIntervalSeconds: 5,
        outputs: outputs.map(({ output, bins }) => ({ output, bins }))
      },
      aiInstructions: {
        returnFormat: { schemaVersion: 1, groups: [{ id: groups[0].id, curve: groups[0].curve }] },
        constraints: [
          '只回传示例形状的 JSON；只列出要替换曲线的现有分组，不回传接口成员、接线、频率、保护阈值或其他配置。',
          '节点为 [温度 °C, 输出百分比]；每组 2–16 点，温度范围 0–90°C，转为 f32 后仍严格递增，百分比范围 0–100。',
          '不得削弱设备故障保护；样本不足的温区不宣称已优化。'
        ],
        limitations: [
          '统计是当前曲线下的观察结果，不是逐条时间序列，不是风量或能耗测试；输出百分比与实测 RPM 不等价。',
          '仅在运行中聚合于 RAM；重启或温控参数变更后重新统计。不包含温度失效、故障保护、临时控制或 OTA。',
          '0–90°C 每 5°C 一区（最后一区含 90°C）；空区可能省略。日常仅测各组选定口，无有效测速显示 null，不代表 0 RPM。'
        ]
      }
    };
  }

  // 各次读取都绑定发起时的连接，断开或重连即不再发后续命令。
  function scopedRequest(request, active) {
    const ensureActive = () => { if (!active()) throw new Error('设备连接已变化，请在重新连接后重试。'); };
    return async (action, payload) => {
      ensureActive();
      const result = await request(action, payload);
      ensureActive();
      return result;
    };
  }

  async function confirmCurves(request, preview, invalidateReadback) {
    if (!matchesConfig(await request('readConfig'), preview.before)) {
      invalidateReadback();
      throw new Error('设备分组或曲线已变化，请重新读取设备配置并生成预览。');
    }
    // 写入回执不是校验；从此不能以之前的缓存为依据再次保存整份配置。
    invalidateReadback();
    try {
      await request('replaceThermalCurves', { groups: preview.groups });
    } catch (error) {
      throw new Error(`曲线写入未获确认：${error.message} 请重新读取设备配置。`);
    }
    let actual;
    try {
      actual = await request('readConfig');
      if (!matchesConfig(actual, preview.groups)) throw new Error('曲线或分组成员与预览不一致。');
    } catch (error) {
      throw new Error(`未能确认曲线已保存：${error.message} 请重新读取设备配置。`);
    }
    return actual;
  }

  function validateSchemes(value) {
    if (!Array.isArray(value?.schemes) || value.schemes.length > MAX_SCHEMES) throw new Error('手机返回的本机方案格式无效。');
    return value.schemes.map(scheme => ({ name: schemeName(scheme?.name), groups: validateGroups(scheme?.groups, true) }));
  }

  function schemeName(value) {
    const name = typeof value === 'string' ? value.trim() : '';
    if (!name || name.length > 48 || /[\u0000-\u001f\u007f]/.test(name)) throw new Error('方案名称须为 1–48 个字符，不能包含控制字符。');
    return name;
  }

  function canUseFan(mode, action) {
    return action === 'self_test' ? mode === 'three_wire' || mode === 'four_wire'
      : action === 'full_speed' && (mode === 'four_wire' || mode === 'independent_pwm');
  }

  function createUi({
    document, state, request, updateConfig, refresh, onCapability, isOutputConfigured, hasCurveDraft, acceptCurves, showToast, available,
    recordsAvailable, wifiEndpoint, copyText, fillCurveDraft
  }) {
    if (!available) return null;
    const $ = id => document.getElementById(id);
    const node = (tag, text) => {
      const element = document.createElement(tag);
      if (text !== undefined) element.textContent = text;
      return element;
    };
    const on = (id, type, handler) => $(id).addEventListener(type, handler);
    const onClick = (id, handler) => on(id, 'click', handler);
    let capability = null;
    let detecting = null;
    let operation = null;
    let temporaryCommand = null;
    let schemes = null;
    let chipsSignature = '';
    let copyFeedbackTimer = null;
    let preview = null;
    // 设备记录列表与详情都来自一次性的 HTTP 请求；用 token 丢弃换页/换连接后才到达的回执。
    let records = null;
    let recordsMessage = '';
    let recordsLoading = false;
    let recordsToken = 0;
    let autoLoadRecords = false;
    let currentRecord = null;
    let recordDetail = null;
    let recordLoading = false;
    let recordError = '';
    let recordToken = 0;

    const active = connection => !!connection && state.connected === connection && !state.disconnecting;
    const supported = () => !!state.connected && capability === true;
    const temporary = () => supported() ? state.status?.temporaryFan : null;
    const hasTemporaryControl = () => !!temporaryCommand || temporary()?.state === 'running';
    const canOperate = () => supported() && !state.disconnecting && !state.configBusy && !state.authPending && !operation;
    const setMessage = (id, message) => {
      const target = $(id);
      if (target.textContent !== message) target.textContent = message;
      target.hidden = !message;
    };
    // 本机方案与导入在调速曲线页，风扇工具在运行统计页：错误显示到当前页面可见的位置。
    const reportError = message => {
      const curves = state.detail === 'curves';
      setMessage(curves ? 'curve-error' : 'thermal-error', message);
      setMessage(curves ? 'thermal-error' : 'curve-error', '');
      const target = $(curves ? 'curve-error' : 'thermal-error');
      if (message) target.scrollIntoView?.({ block: 'nearest' });
    };
    const fmt = value => Number.isFinite(value) ? String(Number(value.toPrecision(9))) : '—';

    function render() {
      const ready = supported();
      const writable = canOperate() && !hasTemporaryControl();
      $('thermal-tools').hidden = !ready;
      setMessage('thermal-capability', ready ? '' : !state.connected ? '请先在设置页连接设备。'
        : capability === false ? '当前固件不支持运行统计与风扇工具，请升级固件。原有连接和调速功能仍可用。'
        : capability === 'error' ? '未能确认设备是否支持运行统计，请重试。' : '正在检查固件支持情况…');
      $('thermal-retry-capabilities').hidden = capability !== 'error';
      for (const id of ['thermal-copy', 'thermal-save-file']) $(id).disabled = !writable;
      $('thermal-confirm').disabled = !writable || !preview;
      $('thermal-preview-cancel').disabled = !!operation;
      renderSchemeChips();
      renderImportControls();
      renderRecords();
      renderTemporary(ready);
    }

    function renderTemporary(ready) {
      const temp = temporary();
      const running = temp?.state === 'running';
      const output = OUTPUTS.includes(temp?.output) ? LABELS[temp.output] : '';
      const name = temp?.mode === 'self_test' ? '测速自检' : '一键满速';
      const seconds = Number.isFinite(temp?.remainingSeconds) ? Math.max(0, Math.ceil(temp.remainingSeconds)) : null;
      let message = '自动温控中';
      if (temporaryCommand) message = '等待设备确认临时控制…';
      else if (!temp) message = '等待读取设备临时控制状态。';
      else if (running) message = `${output} ${name}中${seconds === null ? '' : ` · 剩余 ${seconds} 秒`}`;
      else if (temp.state === 'completed' && temp.mode === 'self_test') {
        message = Number.isFinite(temp.maxRpm) ? `${output} 自检最高 ${temp.maxRpm} RPM · 已恢复自动`
          : `${output} 未读到测速信号，请检查接线和 PPR。已恢复自动。`;
      } else if (temp.state === 'completed') message = `${output} 满速已结束，已恢复自动。`;
      else if (temp.state === 'stopped') message = `${output} 临时控制已退出，设备已接管输出。`;
      setMessage('thermal-temporary-status', message);
      setMessage('thermal-active-shortcut', running ? message : '');
      const faults = Array.isArray(state.status?.faults) && state.status.faults.length > 0;
      const otaBusy = state.status?.ota && !['idle', 'failed'].includes(state.status.ota.state);
      const fanReady = ready && !!temp && !running && !temporaryCommand && !state.disconnecting &&
        !state.configBusy && !state.authPending && !state.wifiBusy && !faults && !otaBusy;
      for (const id of ['fan_a', 'fan_b']) {
        const mode = state.savedConfig?.outputs.find(item => item.id === id)?.mode;
        const configured = isOutputConfigured(id);
        $(`thermal-test-${id}`).disabled = !fanReady || !configured || !canUseFan(mode, 'self_test');
        $(`thermal-full-${id}`).disabled = !fanReady || !configured || !canUseFan(mode, 'full_speed');
        setMessage(`thermal-fan-note-${id}`, !mode ? '等待读取已保存的接口接线设置。'
          : !configured ? '请先在调速页确认并保存该接口的接线方式。' : mode === 'three_wire' ? '三线：EN 供电线斩波调速 + FG 测速；风扇 A/B 共用供电，自检可能使两口同时上电，不支持单口满速。'
          : mode === 'two_wire' ? '两线：EN 供电线斩波调速，无 FG 测速；不支持测速自检或单口满速。'
          : mode === 'four_wire' ? '四线：支持 FG 测速自检和单口 PWM 满速。'
          : mode === 'independent_pwm' ? '独立 PWM：支持单口满速，不支持 FG 自检。' : '该接线方式不支持临时控制。');
      }
      $('thermal-stop').disabled = !ready || !running || !!temporaryCommand || state.disconnecting;
    }

    async function run(task) {
      if (!canOperate()) return;
      const connection = state.connected;
      const mine = {};
      operation = mine;
      reportError('');
      render();
      const scoped = scopedRequest(request, () => active(connection));
      try { await task(scoped, connection); }
      catch (error) { if (active(connection) && operation === mine) reportError(error.message); }
      finally {
        if (operation === mine) { operation = null; render(); }
      }
    }

    async function detect() {
      const connection = state.connected;
      if (!active(connection) || detecting || typeof capability === 'boolean') return;
      detecting = connection;
      capability = null;
      render();
      try {
        const result = await request('getThermalCapabilities');
        if (active(connection)) capability = typeof result?.supported === 'boolean' ? result.supported : 'error';
      } catch (_) { if (active(connection)) capability = 'error'; }
      finally {
        if (detecting === connection) { detecting = null; render(); onCapability(); }
      }
      if (active(connection) && supported() && (state.detail === 'thermal' || state.detail === 'curves')) loadDetail();
    }

    // ———— 设备记录：列表 / 详情（HTTP 经原生桥接，与 BLE 连接状态分开） ————
    const recordsReady = () => !!recordsAvailable && supported();
    const recordsEndpoint = () => recordsReady() ? (wifiEndpoint?.() || null) : null;

    function clearRecordCharts() {
      $('thermal-record-charts').hidden = true;
      for (const id of ['thermal-record-temp-chart', 'thermal-record-rpm-chart']) $(id).replaceChildren();
      for (const id of ['thermal-record-temp-readout', 'thermal-record-rpm-readout']) {
        $(id).textContent = '';
        $(id).hidden = true;
      }
      setMessage('thermal-record-detail-meta', '');
    }

    function resetRecordDetail() {
      recordToken++;
      currentRecord = null;
      recordDetail = null;
      recordLoading = false;
      recordError = '';
      $('thermal-record-detail-title').textContent = '记录详情';
      clearRecordCharts();
    }

    function renderRecords() {
      const panel = $('thermal-records-panel');
      panel.hidden = !recordsAvailable;
      if (panel.hidden) return;
      const endpoint = recordsEndpoint();
      const detailOpen = !!currentRecord || recordLoading || !!recordError;
      $('thermal-records-list-view').hidden = detailOpen;
      $('thermal-record-detail-view').hidden = !detailOpen;
      // 详情视图已提供“返回列表”，列表刷新按钮只在列表视图出现，避免误触把当前记录顶掉。
      $('thermal-records-refresh').hidden = detailOpen;
      $('thermal-records-refresh').disabled = recordsLoading || !endpoint;
      $('thermal-record-retry').hidden = !(recordError && currentRecord) || recordLoading;
      $('thermal-record-retry').disabled = recordLoading;
      setMessage('thermal-records-hint', endpoint ? ''
        : '请先在设置页开启设备热点，并在手机的 Wi-Fi 设置中连接后重试。');
      setMessage('thermal-records-status', recordsLoading ? '正在读取设备记录列表…' : recordsMessage);
      setMessage('thermal-record-detail-status', recordLoading ? '正在下载记录，最长等待 30 秒…' : '');
      setMessage('thermal-record-detail-error', recordError);
      if (autoLoadRecords && endpoint && !recordsLoading) {
        autoLoadRecords = false;
        void loadRecords();
      }
    }

    function renderRecordList() {
      const list = $('thermal-records-list');
      if (!records?.records.length) {
        list.replaceChildren();
        list.hidden = true;
        return;
      }
      list.replaceChildren(...records.records.map(record => {
        const button = node('button');
        button.type = 'button';
        button.className = 'record-row';
        button.dataset.recordId = String(record.id);
        button.setAttribute('aria-label',
          `打开记录 ${record.id}，开始 ${formatClock(record.startUptimeSec)}，采样 ${record.samples} 点`);
        const main = node('span');
        main.className = 'record-row-main';
        const title = node('strong', `记录 #${record.id}`);
        if (!record.complete) {
          const badge = node('span', '未完成');
          badge.className = 'record-badge';
          title.append(' ', badge);
        }
        main.append(title, node('small',
          `开始 ${formatClock(record.startUptimeSec)} · 采样 ${record.samples} 点 · ${formatCount(record.bytes)} 字节 · 每 ${formatPeriod(record.periodMs)}一点`));
        const duration = node('span', formatClock(record.samples > 1 ? (record.samples - 1) * record.periodMs / 1000 : 0));
        duration.className = 'record-row-duration';
        button.append(main, duration);
        button.addEventListener('click', () => { if (!button.disabled) void openRecord(record); });
        return button;
      }));
      list.hidden = false;
    }

    async function loadRecords() {
      if (!recordsAvailable || recordsLoading || !supported()) return;
      const endpoint = recordsEndpoint();
      if (!endpoint) { renderRecords(); return; }
      const token = ++recordsToken;
      recordsLoading = true;
      recordsMessage = '';
      records = null;
      resetRecordDetail();
      renderRecordList();
      renderRecords();
      try {
        const result = readRecordList(await request('fetchRecords', { ipv4: endpoint }));
        if (token !== recordsToken) return;
        records = result;
        recordsMessage = result.records.length
          ? `共 ${result.records.length} 条记录 · 设备最多保存 ${result.capacitySamples} 个采样点`
          : '设备上还没有运行记录。';
      } catch (error) {
        if (token !== recordsToken) return;
        recordsMessage = `读取记录列表失败：${error.message}`;
      } finally {
        if (token === recordsToken) {
          recordsLoading = false;
          renderRecordList();
          renderRecords();
        }
      }
    }

    function renderRecordCharts(record, detail) {
      const times = detail.samples.map(sample => sample.second);
      const temperatures = detail.samples.map(sample => sample.temperatureC);
      const fanA = detail.samples.map(sample => sample.rpmA);
      const fanB = detail.samples.map(sample => sample.rpmB);
      const span = times.length ? times[times.length - 1] : 0;
      const duration = Math.max(span, detail.sampleCount > 1 ? (detail.sampleCount - 1) * detail.periodMs / 1000 : 0);
      const meta = `开始 ${formatClock(detail.startUptimeSec)} · 时长 ${formatClock(duration)} · ${detail.sampleCount} 个采样点 · 每 ${formatPeriod(detail.periodMs)}一点${record.complete ? '' : ' · 记录未完成'}`;
      setMessage('thermal-record-detail-meta', meta);
      $('thermal-record-charts').hidden = false;
      const temperatureValues = temperatures.filter(value => value !== null);
      if (temperatureValues.length) {
        renderLineChart({
          document, host: $('thermal-record-temp-chart'), readout: $('thermal-record-temp-readout'), times,
          series: [{ values: temperatures, lineClass: 'record-line-temp', pointClass: 'record-point-temp' }],
          xAxis: timeAxis(duration), yAxis: temperatureAxis(temperatureValues),
          formatY: value => `${Math.round(value)}`,
          describe: index => {
            const sample = detail.samples[index];
            return `${formatClock(sample.second)} · ${sample.temperatureC === null ? '温度无效' : `${sample.temperatureC} °C`}`;
          },
          ariaLabel: `温度 - 时间折线图，共 ${detail.sampleCount} 个采样点`,
          readoutHint: '点按或滑动图表查看温度。'
        });
      } else {
        $('thermal-record-temp-readout').hidden = true;
        emptyChart(document, $('thermal-record-temp-chart'), '该记录没有有效的温度样本。');
      }
      const fanValues = fanA.filter(value => value !== null).concat(fanB.filter(value => value !== null));
      if (fanValues.length) {
        renderLineChart({
          document, host: $('thermal-record-rpm-chart'), readout: $('thermal-record-rpm-readout'), times,
          series: [
            { values: fanA, lineClass: 'record-line-fan-a', pointClass: 'record-point-fan-a' },
            { values: fanB, lineClass: 'record-line-fan-b', pointClass: 'record-point-fan-b' }
          ],
          xAxis: timeAxis(duration), yAxis: rpmAxis(fanValues),
          formatY: value => formatCount(Math.round(value)),
          describe: index => {
            const sample = detail.samples[index];
            const rpmText = value => value === null ? '无效' : `${formatCount(value)} RPM`;
            return `${formatClock(sample.second)} · 风扇 A ${rpmText(sample.rpmA)} · 风扇 B ${rpmText(sample.rpmB)}`;
          },
          ariaLabel: `风扇 A 与风扇 B 转速 - 时间折线图，共 ${detail.sampleCount} 个采样点`,
          readoutHint: '点按或滑动图表查看转速。'
        });
      } else {
        $('thermal-record-rpm-readout').hidden = true;
        emptyChart(document, $('thermal-record-rpm-chart'), '该记录没有有效的转速样本。');
      }
    }

    async function openRecord(record) {
      if (!recordsAvailable || recordLoading || !supported()) return;
      const endpoint = recordsEndpoint();
      if (!endpoint) { renderRecords(); return; }
      const token = ++recordToken;
      currentRecord = record;
      recordDetail = null;
      recordLoading = true;
      recordError = '';
      $('thermal-record-detail-title').textContent = `记录 #${record.id}`;
      clearRecordCharts();
      renderRecords();
      try {
        const response = await request('fetchRecord', { ipv4: endpoint, id: record.id });
        if (token !== recordToken) return;
        // 原生返回 { byteLength, base64 }：二进制经 Base64 传回（记录 ≤ 32 KiB，无需临时文件）。
        const parsed = readRecord(response?.base64);
        recordDetail = parsed;
        renderRecordCharts(record, parsed);
      } catch (error) {
        if (token !== recordToken) return;
        recordError = error.message;
      } finally {
        if (token === recordToken) {
          recordLoading = false;
          renderRecords();
        }
      }
    }

    function closeRecord() {
      resetRecordDetail();
      renderRecords();
    }

    // ———— 本机方案 chips（调速曲线页顶部） ————
    let chipsBuilt = [];
    const schemeActive = index => {
      if (!schemes?.[index] || !state.savedConfig) return false;
      try { return matchesConfig(state.savedConfig, schemes[index].groups); } catch (_) { return false; }
    };

    function renderSchemeChips() {
      const chips = $('curve-scheme-chips');
      const add = $('curve-scheme-add');
      const create = $('curve-scheme-create');
      const ready = supported();
      const free = canOperate();
      const local = !!state.connected?.id && schemes !== null;
      const active = (schemes || []).map((_, index) => schemeActive(index));
      const signature = JSON.stringify({
        names: (schemes || []).map(scheme => scheme.name), active, ready, free, local
      });
      add.disabled = !free || !local || (schemes?.length || 0) >= MAX_SCHEMES;
      if (create.hidden === false && (!free || !local)) create.hidden = true;
      setMessage('curve-scheme-status', !state.connected ? '请先连接设备。'
        : capability === false ? '当前固件不支持本机方案。'
        : schemes === null ? '正在读取本机方案…'
        : schemes.length ? `${schemes.length} / ${MAX_SCHEMES} 套 · 仅保存在本机${active.some(Boolean) ? ' · 当前生效已高亮' : ''}`
        : `暂无本机方案；点「+」把设备当前曲线保存为一套。`);
      if (signature === chipsSignature && chipsBuilt.length === (schemes?.length || 0)) return;
      chipsSignature = signature;
      chipsBuilt = schemes || [];
      chips.replaceChildren(...(schemes || []).map((scheme, index) => {
        const item = node('span');
        item.className = `scheme-chip${active[index] ? ' is-active' : ''}`;
        item.setAttribute('role', 'listitem');
        const main = node('button', scheme.name);
        main.type = 'button';
        main.className = 'scheme-chip-main';
        main.setAttribute('aria-pressed', String(!!active[index]));
        main.title = active[index] ? '当前生效的方案' : '预览切换到此方案';
        main.disabled = !free || !ready;
        main.addEventListener('click', () => {
          if (main.disabled) return;
          clearPreview();
          prepare('scheme', () => schemes[index].groups);
        });
        const remove = node('button', '×');
        remove.type = 'button';
        remove.className = 'scheme-chip-delete';
        remove.setAttribute('aria-label', `删除本机方案 ${scheme.name}`);
        remove.disabled = !free || !local;
        remove.addEventListener('click', () => {
          if (remove.disabled) return;
          void deleteScheme(index);
        });
        item.append(main, remove);
        return item;
      }));
    }

    async function loadSchemes(scoped, connection) {
      if (!connection.id) return;
      schemes = validateSchemes(await scoped('loadThermalSchemes', { deviceId: connection.id }));
      chipsSignature = '';
      renderSchemeChips();
    }

    function loadDetail() {
      // 配置初读与能力探测可同时进行，等配置锁释放再读本机方案，避免漏掉首次进入。
      if (!supported() || !canOperate()) return;
      void run(async (scoped, connection) => {
        if (schemes === null) await loadSchemes(scoped, connection);
      });
    }

    // ———— 导入弹窗 ————
    function importDialog() { return $('curve-import-dialog'); }

    function closeImportDialog() {
      const dialog = importDialog();
      if (typeof dialog.close === 'function') dialog.close();
      else dialog.open = false;
      setMessage('curve-import-error', '');
    }

    function openImportDialog() {
      if (!canOperate() || hasTemporaryControl()) return;
      clearPreview();
      $('curve-import-text').value = '';
      setMessage('curve-import-error', '');
      const dialog = importDialog();
      if (typeof dialog.showModal === 'function') dialog.showModal();
      else dialog.open = true;
      $('curve-import-text').focus?.({ preventScroll: true });
    }

    function renderImportControls() {
      const button = $('curve-import-open');
      button.disabled = !canOperate() || !state.savedConfig;
    }

    function aiFormatText() {
      const groups = (state.savedConfig?.groups || []).map(group => ({
        id: group.id, outputs: group.outputs, tachOutput: group.tachOutput ?? null, curve: group.curve
      }));
      return [
        '请按下面的分组结构改写曲线，只回传 id 与 curve（outputs/tachOutput 仅供理解现有分组，导入时不能修改）：',
        JSON.stringify({ schemaVersion: 1, groups }, null, 2),
        '',
        '取值说明：',
        '- curve 为 [温度 °C, 输出百分比]；每组 2–16 个点。',
        '- 温度 0–90 °C 且严格递增（转 f32 后不能重合）；百分比 0–100。',
        '- 只替换列出的现有分组；不要回传接线方式、频率、成员、保护阈值等配置。'
      ].join('\n');
    }

    async function copyAiFormat() {
      const button = $('curve-import-copy');
      try {
        await copyText?.(aiFormatText());
        if (typeof copyText !== 'function') throw new Error('当前环境不支持自动复制。');
        button.textContent = '已复制';
        clearTimeout(copyFeedbackTimer);
        copyFeedbackTimer = setTimeout(() => { button.textContent = '复制格式给 AI'; }, 2000);
      } catch (error) {
        setMessage('curve-import-error', `无法复制：${error.message}`);
      }
    }

    function importCurves() {
      setMessage('curve-import-error', '');
      try {
        const groups = parseImport($('curve-import-text').value);
        if (typeof fillCurveDraft !== 'function') throw new Error('当前应用不支持导入到曲线编辑器。');
        fillCurveDraft(groups);
        closeImportDialog();
        showToast(`已导入 ${groups.length} 个分组的曲线，保存后写入设备。`);
      } catch (error) {
        setMessage('curve-import-error', error.message);
      }
    }

    async function deleteScheme(index) {
      const scheme = schemes?.[index];
      if (!scheme) return;
      void run(async (scoped, connection) => {
        const next = schemes.filter((_, position) => position !== index);
        await scoped('saveThermalSchemes', { deviceId: connection.id, schemes: next });
        schemes = next;
        chipsSignature = '';
        clearPreview();
        renderSchemeChips();
        showToast(`已删除本机方案「${scheme.name}」。`);
      });
    }

    function showSchemeCreate() {
      if (!canOperate()) return;
      $('curve-scheme-create').hidden = false;
      $('curve-scheme-name').value = '';
      $('curve-scheme-name').focus?.();
    }

    function hideSchemeCreate() {
      $('curve-scheme-create').hidden = true;
      $('curve-scheme-name').value = '';
    }

    function createScheme() {
      if (!schemes || !canOperate()) return;
      const name = schemeName($('curve-scheme-name').value);
      if (schemes.some(scheme => scheme.name === name)) throw new Error('已有同名本机方案，请使用其他名称。');
      if (schemes.length >= MAX_SCHEMES) throw new Error('每台设备最多保存 8 套本机方案。');
      void run(async (scoped, connection) => {
        let groups;
        await updateConfig(async () => { groups = configGroups(await scoped('readConfig')); }, false, true);
        const next = [...schemes, { name, groups }];
        await scoped('saveThermalSchemes', { deviceId: connection.id, schemes: next });
        schemes = next;
        chipsSignature = '';
        hideSchemeCreate();
        clearPreview();
        renderSchemeChips();
        showToast('已保存设备当前曲线为本机方案。');
      });
    }

    function clearPreview() {
      preview = null;
      $('thermal-preview').hidden = true;
      $('thermal-preview-groups').replaceChildren();
    }

    function renderPreview(result, source, connection) {
      preview = { ...result, source, connection };
      $('thermal-preview-groups').replaceChildren(...result.groups.map((group, index) => {
        const section = node('article');
        section.className = 'group-card thermal-preview-card';
        section.append(node('h3', group.id), node('p', group.outputs.map(id => LABELS[id]).join('、')));
        const comparison = node('div');
        comparison.className = 'thermal-comparison';
        for (const [label, curve] of [['设备已保存', result.before[index].curve], ['即将写入', group.curve]]) {
          const column = node('div');
          column.append(node('strong', label));
          const list = node('ol');
          for (const [temperature, duty] of curve) list.append(node('li', `${fmt(temperature)} °C → ${fmt(duty)}%`));
          column.append(list);
          comparison.append(column);
        }
        section.append(comparison);
        return section;
      }));
      $('thermal-preview').hidden = false;
      $('thermal-preview').focus();
    }

    function prepare(source, proposal) {
      if (hasTemporaryControl()) return;
      clearPreview();
      reportError('');
      void run(async (scoped, connection) => {
        const proposed = proposal();
        await updateConfig(async () => {
          const result = makePreview(await scoped('readConfig'), proposed);
          if (active(connection)) renderPreview(result, source, connection);
        }, false, true);
      });
    }

    function applyPreview() {
      const target = preview;
      if (!target || !active(target.connection) || hasTemporaryControl()) return;
      void run(async scoped => {
        if (hasCurveDraft()) throw new Error('调速曲线页有未保存的修改，请先保存或重新读取设备配置。');
        clearPreview();
        await updateConfig(async () => {
          const verified = await confirmCurves(scoped, target, () => { state.savedConfig = null; });
          acceptCurves(verified);
          showToast('设备回读已确认曲线和分组成员。');
        }, false, true);
      });
    }

    function exportJson(action) {
      if (hasTemporaryControl()) return;
      void run(async scoped => {
        let text;
        await updateConfig(async () => {
          const before = await scoped('readConfig');
          const snapshots = [];
          for (const output of OUTPUTS) snapshots.push(await scoped('readThermalHistory', { output }));
          const after = await scoped('readConfig');
          if (JSON.stringify(before) !== JSON.stringify(after)) throw new Error('读取期间设备配置变化，请重新导出。');
          text = JSON.stringify(buildExport(after, snapshots), null, 2);
        }, false, true);
        const result = await scoped(action, { text });
        if (result?.cancelled || result?.canceled) return;
        showToast(action === 'copyThermalJson' ? '统计 JSON 已复制。' : '统计 JSON 已保存。');
      });
    }

    async function commandFan(mode, output) {
      const button = mode === 'stop' ? 'thermal-stop' : `thermal-${mode === 'self_test' ? 'test' : 'full'}-${output}`;
      if ($(button).disabled) return;
      const connection = state.connected;
      const mine = {};
      const scoped = scopedRequest(request, () => active(connection));
      temporaryCommand = mine;
      reportError('');
      refresh();
      try {
        await scoped('setTemporaryFan', output ? { mode, output } : { mode });
        try { await scoped('readStatus'); }
        catch (error) { if (active(connection)) reportError(`指令已发送，但未能读取控制状态：${error.message}`); }
      } catch (error) { if (active(connection)) reportError(error.message); }
      finally {
        if (temporaryCommand === mine) { temporaryCommand = null; refresh(); }
      }
    }

    for (const entry of document.querySelectorAll('[data-thermal-entry]')) entry.hidden = false;
    onClick('thermal-retry-capabilities', detect);
    onClick('thermal-records-refresh', () => { void loadRecords(); });
    onClick('thermal-record-back', closeRecord);
    onClick('thermal-record-retry', () => { if (currentRecord) void openRecord(currentRecord); });
    onClick('thermal-copy', () => exportJson('copyThermalJson'));
    onClick('thermal-save-file', () => exportJson('saveThermalJson'));
    onClick('thermal-preview-cancel', clearPreview);
    onClick('thermal-confirm', applyPreview);
    // 本机方案：芯片切换（= 原“预览切换”）、删除、＋新建。
    onClick('curve-scheme-add', showSchemeCreate);
    onClick('curve-scheme-create-cancel', hideSchemeCreate);
    onClick('curve-scheme-create-confirm', () => {
      try { createScheme(); } catch (error) { reportError(error.message); }
    });
    on('curve-scheme-name', 'keydown', event => {
      if (event.key !== 'Enter') return;
      event.preventDefault?.();
      try { createScheme(); } catch (error) { reportError(error.message); }
    });
    // 导入弹窗：只把解析后的曲线填进编辑器，保存后由既有“保存调速曲线”写入设备。
    onClick('curve-import-open', openImportDialog);
    onClick('curve-import-cancel', closeImportDialog);
    onClick('curve-import-confirm', importCurves);
    onClick('curve-import-copy', () => { void copyAiFormat(); });
    on('curve-import-dialog', 'close', () => setMessage('curve-import-error', ''));
    for (const id of ['fan_a', 'fan_b']) {
      onClick(`thermal-test-${id}`, () => { void commandFan('self_test', id); });
      onClick(`thermal-full-${id}`, () => { void commandFan('full_speed', id); });
    }
    onClick('thermal-stop', () => { void commandFan('stop'); });

    return Object.freeze({
      render, hasTemporaryControl, supportsThreeWire: supported,
      onConnectionChange() {
        capability = detecting = operation = temporaryCommand = schemes = null;
        chipsSignature = '';
        autoLoadRecords = false;
        recordsToken++;
        records = null;
        recordsMessage = '';
        recordsLoading = false;
        resetRecordDetail();
        hideSchemeCreate();
        closeImportDialog();
        $('curve-import-text').value = '';
        clearPreview();
        reportError('');
        renderRecordList();
        renderSchemeChips();
        if (state.connected) void detect();
      },
      enter() {
        if (records === null) autoLoadRecords = true;
        if (supported()) loadDetail(); else void detect();
        render();
      },
      // 调速曲线页进入时也要加载本机方案并探测固件能力（曲线页不再依赖运行统计页）。
      onCurvesEnter() {
        render();
        if (!state.connected) return;
        if (typeof capability !== 'boolean' && !detecting) { void detect(); return; }
        if (supported()) loadDetail();
      },
      leave() {
        recordsToken++;
        recordsLoading = false;
        autoLoadRecords = false;
        closeRecord();
        clearPreview();
        hideSchemeCreate();
        closeImportDialog();
        reportError('');
        render();
      },
      onConfigAvailable() {
        if ((state.detail === 'thermal' || state.detail === 'curves') && supported()) loadDetail();
      }
    });
  }

  const tools = Object.freeze({
    parseImport, makePreview, matchesConfig, readHistory, buildExport, scopedRequest, confirmCurves, canUseFan, createUi,
    readRecordList, readRecord, decodeBase64, formatClock, formatPeriod, timeAxis, temperatureAxis, rpmAxis
  });
  if (typeof module !== 'undefined' && module.exports) module.exports = tools;
  else window.thermoThermalTools = tools;
})();
